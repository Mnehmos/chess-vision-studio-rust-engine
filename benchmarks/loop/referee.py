"""Plays engine-vs-engine matches over UCI, with python-chess as the independent referee.

Runs the same on Windows, Linux and macOS and needs only `pip install chess`. The rules come
from python-chess, never from the engine under test, so a change that breaks move generation
shows up as an illegal move instead of being agreed on by both sides.

A side that sends an illegal move, crashes, or stops answering loses the game and the fault
is reported. Every opening is played twice with colours swapped.
"""
from __future__ import annotations

import multiprocessing as mp
import subprocess
import threading
import time
from dataclasses import dataclass, field

import chess

MAX_PLIES = 400
HANG_SECONDS = 60.0


@dataclass(frozen=True)
class Limits:
    """Either a fixed node budget per move, or a clock of base + increment in seconds."""

    nodes: int | None = None
    base: float | None = None
    inc: float = 0.0

    def label(self) -> str:
        return f"nodes:{self.nodes}" if self.nodes else f"{self.base:g}+{self.inc:g}"


@dataclass(frozen=True)
class Job:
    index: int
    fen: str
    cand_white: bool


@dataclass
class GameResult:
    index: int
    fen: str
    cand_white: bool
    score: float  # candidate point of view: 1, 0.5 or 0
    reason: str
    fault: str | None = None  # "cand" or "base" when a side broke the protocol or the rules
    moves: list[str] = field(default_factory=list)


class EngineFault(Exception):
    pass


class Engine:
    """`cmd` is the argv; entries of the form "option:Name=Value" become UCI options, and
    "nodes:N" gives this engine its own node budget whenever the match uses one."""

    def __init__(self, cmd: list[str]):
        options = [c.removeprefix("option:") for c in cmd if c.startswith("option:")]
        cmd = [c for c in cmd if not c.startswith("option:")]
        own = [int(c.removeprefix("nodes:")) for c in cmd if c.startswith("nodes:")]
        self.own_nodes = own[0] if own else None
        cmd = [c for c in cmd if not c.startswith("nodes:")]
        self.proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, bufsize=1)
        self.send("uci")
        self.wait_for("uciok")
        for option in options:
            name, value = option.split("=", 1)
            self.send(f"setoption name {name} value {value}")

    def send(self, line: str) -> None:
        try:
            self.proc.stdin.write(line + "\n")
            self.proc.stdin.flush()
        except OSError as e:
            raise EngineFault("engine exited") from e

    def wait_for(self, token: str) -> str:
        """Return the first line starting with `token`; kill the engine if it never comes."""
        timer = threading.Timer(HANG_SECONDS, self.proc.kill)
        timer.start()
        try:
            for line in self.proc.stdout:
                if line.startswith(token):
                    return line.strip()
        finally:
            timer.cancel()
        raise EngineFault("engine exited or stopped answering")

    def new_game(self) -> None:
        self.send("ucinewgame")
        self.send("isready")
        self.wait_for("readyok")

    def best_move(self, position: str, go: str) -> str:
        if self.own_nodes and go.startswith("go nodes "):
            go = f"go nodes {self.own_nodes}"
        self.send(position)
        self.send(go)
        parts = self.wait_for("bestmove").split()
        return parts[1] if len(parts) > 1 else "(none)"

    def close(self) -> None:
        self.proc.kill()
        self.proc.wait()


def _draw_reason(board: chess.Board) -> str | None:
    if board.is_insufficient_material():
        return "insufficient material"
    if board.halfmove_clock >= 100:
        return "fifty moves"
    if board.is_repetition(3):
        return "repetition"
    return None


def play_game(cand: Engine, base: Engine, job: Job, limits: Limits) -> GameResult:
    fen = " ".join(job.fen.split()[:4]) + " 0 1"
    board = chess.Board(fen)
    white, black = (cand, base) if job.cand_white else (base, cand)
    clock = {chess.WHITE: limits.base, chess.BLACK: limits.base}
    moves: list[str] = []

    def finish(cand_score: float, reason: str, fault: str | None = None) -> GameResult:
        return GameResult(job.index, job.fen, job.cand_white, cand_score, reason, fault, moves)

    cand.new_game()
    base.new_game()
    while True:
        cand_to_move = (board.turn == chess.WHITE) == job.cand_white
        if not any(board.legal_moves):
            if board.is_check():
                return finish(0.0 if cand_to_move else 1.0, "checkmate")
            return finish(0.5, "stalemate")
        if reason := _draw_reason(board):
            return finish(0.5, reason)
        if len(moves) >= MAX_PLIES:
            return finish(0.5, "move limit")

        engine = white if board.turn == chess.WHITE else black
        side = "cand" if cand_to_move else "base"
        loss = 0.0 if cand_to_move else 1.0
        position = f"position fen {fen}" + (" moves " + " ".join(moves) if moves else "")
        if limits.nodes:
            go = f"go nodes {limits.nodes}"
        else:
            inc = int(limits.inc * 1000)
            go = (f"go wtime {int(clock[chess.WHITE] * 1000)} btime {int(clock[chess.BLACK] * 1000)}"
                  f" winc {inc} binc {inc}")
        started = time.perf_counter()
        try:
            uci = engine.best_move(position, go)
        except EngineFault as e:
            return finish(loss, str(e), fault=side)
        if not limits.nodes:
            clock[board.turn] -= time.perf_counter() - started
            if clock[board.turn] < 0:
                return finish(loss, "time forfeit")
            clock[board.turn] += limits.inc
        try:
            move = chess.Move.from_uci(uci)
        except ValueError:
            move = None
        if move is None or move not in board.legal_moves:
            return finish(loss, f"illegal move {uci}", fault=side)
        board.push(move)
        moves.append(uci)


# ── worker pool ──────────────────────────────────────────────────────────────

_worker: dict = {}


def _init_worker(cand_cmd, base_cmd, limits):
    _worker.update(cmds={"cand": cand_cmd, "base": base_cmd}, limits=limits, engines={})


def _run_job(job: Job) -> GameResult:
    engines = _worker["engines"]
    for side, cmd in _worker["cmds"].items():
        if side not in engines:
            try:
                engines[side] = Engine(cmd)
            except (EngineFault, OSError) as e:
                return GameResult(job.index, job.fen, job.cand_white,
                                  0.0 if side == "cand" else 1.0, f"did not start: {e}", side)
    try:
        result = play_game(engines["cand"], engines["base"], job, _worker["limits"])
    except EngineFault as e:  # died between games: cannot tell the sides apart cheaply
        dead = "cand" if engines["cand"].proc.poll() is not None else "base"
        result = GameResult(job.index, job.fen, job.cand_white,
                            0.0 if dead == "cand" else 1.0, str(e), dead)
    if result.fault:  # never reuse a process that misbehaved
        for engine in engines.values():
            engine.close()
        engines.clear()
    return result


class Match:
    """A reusable set of engine processes. Engines exit when their worker's pipes close."""

    def __init__(self, cand_cmd: list[str], base_cmd: list[str], limits: Limits, concurrency: int):
        self.pool = mp.get_context("spawn").Pool(
            concurrency, initializer=_init_worker, initargs=(cand_cmd, base_cmd, limits))

    def play(self, fens: list[str]) -> list[GameResult]:
        """Two games per opening, colours swapped; results in opening order."""
        jobs = [Job(2 * i + swap, fen, cand_white=not swap)
                for i, fen in enumerate(fens) for swap in (0, 1)]
        return sorted(self.pool.imap_unordered(_run_job, jobs), key=lambda r: r.index)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.pool.terminate()
        self.pool.join()
