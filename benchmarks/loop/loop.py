#!/usr/bin/env python3
"""Round runner for the self-improving engine loop. See README.md in this folder.

  python benchmarks/loop/loop.py init     --run pilot
  python benchmarks/loop/loop.py selfplay --run pilot
  python benchmarks/loop/loop.py round    --run pilot -m "what changed and why"
  python benchmarks/loop/loop.py status   --run pilot
  python benchmarks/loop/loop.py final    --run pilot [--stockfish path/to/stockfish]
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import math
import os
import random
import secrets
import shutil
import subprocess
import sys
import time
from dataclasses import asdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "benchmarks" / "scripts"))
import referee  # noqa: E402
import sprt_runner as sr  # noqa: E402

EXE = ".exe" if os.name == "nt" else ""
START_FILE = HERE / "start.json"

DEFAULTS = {
    "rounds": 30,
    "concurrency": max(1, (os.cpu_count() or 2) - 1),
    "nodes": 40_000,
    "openings": 20_000,
    "sealed_openings": 2_000,
    "selfplay_games": 120,
    "screen_games": 400,
    "match_cap": 4_000,
    "match_elo": [0.0, 10.0],
    # The engine spends at least 50 ms on a move, so a smaller increment ends long games on
    # time instead of measuring strength.
    "timed_tc": [3.0, 0.06],
    "timed_cap": 4_000,
    "timed_elo": [-10.0, 0.0],
    "final_games": 4_000,
    "final_tc": [10.0, 0.1],
    "final_timed_games": 1_000,
    # Stockfish strength limits each engine meets in the final test, and games at each.
    "anchor_levels": {"best": [2400, 2600, 2800, 3000], "flagship": [2200, 2400, 2600, 2800]},
    "anchor_games": 200,
    # An outside yardstick: full-strength Stockfish on its own small node budget. Each candidate
    # plays it on the openings the best version played it on. Empty path: no yardstick.
    "yardstick": "",
    "yardstick_nodes": 3_000,
    "yardstick_games": 1_200,
    "yardstick_drop": 10,        # Elo the candidate may score below the best version
    "check_every_kept": 5,
    "check_games": 1_000,
    "batch": 120,
    "final_flagship": True,      # also play the flagship with its net in the final test
}

# What the agent may change. Everything else (match tools, tests, nets, dependencies, and
# the UCI front end with its time management) is outside the experiment.
ALLOWED = ("src/", "fit/")
FORBIDDEN = ("src/bin/", "src/eval/nnue.rs")

# Tests about the rules of chess and determinism. Tests that pin today's evaluation or
# search choices are left out on purpose: changing those is the point of the loop.
RULE_TESTS = ["perft", "fen_validation", "fixed_node_determinism", "see_and_checks"]
RULE_SEARCH_TESTS = ["mate_in_one", "stalemate_root", "always_legal", "make_unmake",
                     "repetition_is_detected", "preserves_mate_detection"]


class Refused(Exception):
    """The request cannot run. No round was used."""


def sh(cmd, cwd=None) -> str:
    p = subprocess.run([str(c) for c in cmd], cwd=cwd, capture_output=True, text=True,
                       encoding="utf-8", errors="replace")
    if p.returncode != 0:
        raise Refused(f"{' '.join(map(str, cmd))} failed:\n{(p.stdout + p.stderr)[-4000:]}")
    return p.stdout


def sha256(path: Path) -> str:
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def path_allowed(path: str) -> bool:
    return path.startswith(ALLOWED) and not path.startswith(FORBIDDEN)


def read_openings(path: Path) -> list[str]:
    return [line for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


# ── run directory ────────────────────────────────────────────────────────────


class Run:
    def __init__(self, name: str):
        self.name = name
        self.dir = REPO / "loop-runs" / name
        self.work = self.dir / "work"
        self.hidden = self.dir / "hidden"
        self.ledger_path = self.dir / "ledger.jsonl"

    def load(self) -> "Run":
        if not (self.dir / "state.json").exists():
            raise Refused(f"no finished setup for run {self.name!r}: use init first")
        # Settings added after a run began take their defaults.
        self.config = DEFAULTS | json.loads((self.dir / "config.json").read_text(encoding="utf-8"))
        self.state = json.loads((self.dir / "state.json").read_text(encoding="utf-8"))
        return self

    def save(self) -> None:
        tmp = self.dir / "state.json.tmp"
        tmp.write_text(json.dumps(self.state, indent=2) + "\n", encoding="utf-8")
        tmp.replace(self.dir / "state.json")

    def log(self, event: dict) -> None:
        with self.ledger_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps({"time": time.strftime("%Y-%m-%dT%H:%M:%S%z"), **event}) + "\n")

    def binary(self, version: str, name: str = "uci") -> Path:
        return self.dir / "bin" / version / f"{name}{EXE}"

    def build(self, version: str) -> None:
        """Build the work folder and store its uci and selfplay programs as `version`."""
        target = self.dir / "target"
        sh(["cargo", "build", "--release", "--bin", "uci", "--bin", "selfplay",
            "--target-dir", target], cwd=self.work)
        for name in ("uci", "selfplay"):
            dest = self.binary(version, name)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(target / "release" / f"{name}{EXE}", dest)

    def take_openings(self, count: int) -> list[str]:
        """The next `count` openings of the working set, wrapping round to its start.
        Never more than the whole set, so no test repeats an opening."""
        book = read_openings(self.hidden / "openings.epd")
        if count > len(book):
            raise Refused(f"a test needs {count} distinct openings, the set has {len(book)}")
        at = self.state["opening_cursor"]
        self.state["opening_cursor"] = (at + count) % len(book)
        self.save()
        return (book + book)[at:at + count]

    def sealed(self) -> list[str]:
        path = self.hidden / "openings-sealed.epd"
        if sha256(path) != self.state["sealed_sha256"]:
            raise Refused("the sealed openings changed since init")
        return read_openings(path)


# ── matches ──────────────────────────────────────────────────────────────────


def play_match(run: Run, label: str, cand: list[str], base: list[str], limits: referee.Limits,
               openings: list[str], elo: list[float] | None = None) -> dict:
    """Play colour-paired games over `openings`. With `elo` bounds, stop as soon as the
    sequential test decides. Returns totals only; the games go to the hidden folder."""
    batch = max(1, run.config["batch"] // 2)
    scores: list[float] = []
    faults: list[str] = []
    forfeits = 0
    verdict = None
    games_path = run.hidden / "games" / f"{label}.jsonl.gz"
    games_path.parent.mkdir(parents=True, exist_ok=True)
    started = time.time()
    with gzip.open(games_path, "wt", encoding="utf-8") as out, \
            referee.Match(cand, base, limits, run.config["concurrency"]) as match:
        for i in range(0, len(openings), batch):
            for game in match.play(openings[i:i + batch]):
                out.write(json.dumps(asdict(game)) + "\n")
                scores.append(game.score)
                forfeits += game.reason == "time forfeit"
                if game.fault:
                    faults.append(f"{game.fault}: {game.reason}")
            if faults:
                break
            if elo:
                verdict = sr.run_sprt(scores, *elo, alpha=0.05, beta=0.05)
                if verdict["boundary"] != "none":
                    scores = scores[:verdict["games"]]
                    break
            print(f"  {label}: {len(scores)} games, {sum(scores) / len(scores):.1%}", flush=True)
    wins, draws, losses = (scores.count(x) for x in (1.0, 0.5, 0.0))
    estimate = sr.elo_point_estimate(wins, draws, losses)
    result = {"games": len(scores), "wins": wins, "losses": losses, "draws": draws,
              "score": round(sum(scores) / len(scores), 4),
              "elo": None if estimate is None else round(estimate, 1),
              "eloMargin95": elo_margin(scores),
              "limits": limits.label(), "seconds": round(time.time() - started)}
    if forfeits:
        result["timeForfeits"] = forfeits
    if faults:
        result["faults"] = faults[:5]
    elif verdict:
        result.update(llr=round(verdict["llr"], 3), boundary=verdict["boundary"],
                      _sprt=verdict)
    return result


def elo_margin(scores: list[float]) -> float | None:
    """Half-width of the 95% range, in Elo, treating games as independent."""
    n = len(scores)
    mean = sum(scores) / n
    if n < 2 or not 0 < mean < 1:
        return None
    sd = (sum((s - mean) ** 2 for s in scores) / (n - 1)) ** 0.5
    slope = 400 / (2.302585 * mean * (1 - mean))
    return round(1.96 * sd / n ** 0.5 * slope, 1)


def describe(r: dict) -> str:
    text = f"{r['wins']}-{r['losses']}-{r['draws']} ({r['score']:.1%}, {r['games']} games)"
    if r["elo"] is not None and r["eloMargin95"] is not None:
        text += f", {r['elo']:+.0f} +/-{r['eloMargin95']:.0f} Elo"
    if r.get("timeForfeits"):
        text += f", {r['timeForfeits']} lost on time"
    if r.get("faults"):
        text += f", FAULT {r['faults'][0]}"
    return text


# ── engine checks ────────────────────────────────────────────────────────────


def signature(uci: Path, fens: list[str], nodes: int) -> list[dict]:
    """Best move, score and depth for each position, each searched from empty tables."""
    engine = referee.Engine([str(uci)])
    rows = []
    try:
        for fen in fens:
            engine.new_game()
            engine.send(f"position fen {fen}")
            engine.send(f"go nodes {nodes}")
            info = {}
            for line in engine.proc.stdout:
                tok = line.split()
                if tok and tok[0] == "info" and "score" in tok:
                    at = tok.index("score")
                    info = {"score": " ".join(tok[at + 1:at + 3]),
                            "depth": int(tok[tok.index("depth") + 1])}
                if tok and tok[0] == "bestmove":
                    rows.append({"fen": fen, "best": tok[1], **info})
                    break
            else:
                raise Refused(f"the engine exited on {fen}")
    except referee.EngineFault as e:
        raise Refused(f"the engine failed its checks: {e}") from e
    finally:
        engine.close()
    return rows


def start_signature() -> dict:
    return json.loads(START_FILE.read_text(encoding="utf-8"))["signature"]


def safety_checks(run: Run) -> None:
    target = ["--release", "--target-dir", run.dir / "target"]
    rules = [arg for t in RULE_TESTS for arg in ("--test", t)]
    sh(["cargo", "test", *target, *rules], cwd=run.work)
    sh(["cargo", "test", *target, "--test", "search", "--", *RULE_SEARCH_TESTS], cwd=run.work)
    fens = [row["fen"] for row in start_signature()["positions"]]
    cand = run.binary("cand")
    if signature(cand, fens, 20_000) != signature(cand, fens, 20_000):
        raise Refused("the engine gave different answers to the same fixed-node searches")


# ── commands ─────────────────────────────────────────────────────────────────


def make_config(overrides: list[str]) -> dict:
    config = dict(DEFAULTS)
    for item in overrides:
        key, _, value = item.partition("=")
        if key not in DEFAULTS:
            raise Refused(f"unknown setting {key!r}; known: {', '.join(DEFAULTS)}")
        config[key] = json.loads(value)
    for key in ("screen_games", "match_cap", "timed_cap", "check_games", "final_games",
                "final_timed_games", "anchor_games", "yardstick_games", "batch"):
        if config[key] < 2 or config[key] % 2:
            raise Refused(f"{key} must be a positive even number")
    if max(config["final_games"], config["final_timed_games"], config["anchor_games"]) // 2 > config["sealed_openings"]:
        raise Refused("sealed_openings is too small for the final test")
    if max(config[k] for k in ("screen_games", "match_cap", "timed_cap", "check_games")) // 2 \
            > config["openings"]:
        raise Refused("openings is too small for one full test")
    return config


def cmd_init(args) -> None:
    run = Run(args.run)
    if run.dir.exists():
        raise Refused(f"{run.dir} already exists")
    config = run.config = make_config(args.set or [])
    start = sh(["git", "rev-parse", f"{args.start}^{{commit}}"], cwd=REPO).strip()
    branch = f"loop/{args.run}"
    run.hidden.mkdir(parents=True)
    sh(["git", "worktree", "add", "-b", branch, run.work, start], cwd=REPO)
    print("Building the starting version", flush=True)
    run.build("start")
    for name in ("uci", "selfplay"):
        run.binary("best", name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(run.binary("start", name), run.binary("best", name))
    if not args.other_start:
        want = start_signature()
        got = signature(run.binary("start"), [r["fen"] for r in want["positions"]], want["nodes"])
        if got != want["positions"]:
            raise Refused(f"{start[:10]} does not play like the starting version in start.json. "
                          "Pass --other-start to begin from a different engine on purpose.")

    print("Generating openings", flush=True)
    sh(["cargo", "build", "--release", "--bin", "make_book", "--target-dir", run.dir / "target"],
       cwd=run.work)
    maker = run.dir / "target" / "release" / f"make_book{EXE}"
    common = ["--threads", config["concurrency"], "--nnue", REPO / "nets/matrix-raw.json",
              "--nnue-cal", REPO / "nets/eval-cal.json"]
    sealed, working = run.hidden / "openings-sealed.epd", run.hidden / "openings.epd"
    # The sealed seed is never stored, so the set cannot be regenerated from this repo.
    sh([maker, "--count", config["sealed_openings"], "--seed", secrets.randbits(63),
        "--out", sealed, *common])
    sh([maker, "--count", config["openings"], "--seed", 20261227, "--exclude", sealed,
        "--out", working, *common])

    (run.dir / "config.json").write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    run.state = {"start_commit": start, "best_commit": start, "branch": branch, "round": 0,
                 "kept": 0, "opening_cursor": 0, "selfplay": 0,
                 "sealed_sha256": sha256(sealed), "final_done": False}
    run.save()
    run.log({"event": "init", "start": start, "config": config,
             "startSha256": sha256(run.binary("start")),
             "openingsSha256": sha256(working), "sealedSha256": sha256(sealed)})
    print(f"Ready. Edit the engine in {run.work}")


def cmd_selfplay(args) -> None:
    run = Run(args.run).load()
    run.state["selfplay"] += 1
    run.save()
    n = run.state["selfplay"]
    games = args.games or run.config["selfplay_games"]
    out = run.dir / "records" / f"selfplay-{n:04d}.jsonl"
    out.parent.mkdir(exist_ok=True)
    seed = random.SystemRandom().getrandbits(63)
    sh([run.binary("best", "selfplay"), "--games", games, "--nodes", run.config["nodes"],
        "--log-moves", "--threads", run.config["concurrency"], "--seed", seed, "--out", out])
    run.log({"event": "selfplay", "n": n, "games": games, "seed": seed,
             "best": run.state["best_commit"]})
    with out.open(encoding="utf-8") as fh:
        print(f"{out}: {sum(1 for _ in fh)} positions from {games} games")


def changed_paths(run: Run) -> list[str]:
    sh(["git", "add", "-A"], cwd=run.work)
    out = sh(["git", "diff", "--cached", "--no-renames", "--name-only", "-z",
              run.state["best_commit"]], cwd=run.work)
    return [p for p in out.split("\0") if p]


def cmd_round(args) -> None:
    run = Run(args.run).load()
    cfg, state = run.config, run.state
    if state["final_done"] or "final_matches" in state:
        raise Refused("the final test has been started, so this run is closed")
    if state["round"] >= cfg["rounds"]:
        raise Refused(f"all {cfg['rounds']} rounds are used; run final")

    paths = changed_paths(run)
    if not paths:
        raise Refused(f"nothing changed in {run.work}")
    if bad := [p for p in paths if not path_allowed(p)]:
        raise Refused("these files are off limits: " + ", ".join(bad))
    tree = sh(["git", "write-tree"], cwd=run.work)
    print("Building and running the safety checks", flush=True)
    run.build("cand")
    if sha256(run.binary("cand")) == sha256(run.binary("best")):
        raise Refused("the change does not alter the engine program")
    safety_checks(run)
    changed_paths(run)
    if sh(["git", "write-tree"], cwd=run.work) != tree:
        raise Refused("files changed while the checks ran")

    state["round"] += 1
    n = state["round"]
    run.save()
    print(f"Round {n}: {args.message}", flush=True)
    sh(["git", "commit", "--no-verify", "-m", f"loop round {n}: {args.message}"], cwd=run.work)
    commit = sh(["git", "rev-parse", "HEAD"], cwd=run.work).strip()
    parent = state["best_commit"]
    patch = run.dir / "patches" / f"round-{n:04d}.patch"
    patch.parent.mkdir(exist_ok=True)
    sh(["git", "diff", "--binary", f"--output={patch}", parent, commit], cwd=run.work)

    results, kept, why = run_tests(run, n)

    verdict = results.get("match", {}).get("_sprt")
    for r in results.values():
        r.pop("_sprt", None)
    entry = {"event": "round", "round": n, "message": args.message, "parent": parent,
             "commit": commit, "candSha256": sha256(run.binary("cand")),
             "kept": kept, "why": why, "results": results}
    if verdict:
        write_sprt_record(run, n, verdict, entry)
    if kept:
        state["best_commit"] = commit
        state["kept"] += 1
        if "yardstick" in results:
            state["yardstick"] = results["yardstick"]
        for name in ("uci", "selfplay"):
            # An engine of the last match may still be exiting, and a running program cannot be
            # overwritten, so replace the file instead.
            new = run.binary("best", name).with_suffix(".new")
            shutil.copy2(run.binary("cand", name), new)
            new.replace(run.binary("best", name))
    else:
        # Only ever this runner's own work folder; the change stays in patches/.
        sh(["git", "reset", "--hard", parent], cwd=run.work)
    run.save()
    run.log(entry)
    for name, r in results.items():
        print(f"  {name}: {describe(r)}")
    print(f"Round {n} {'KEPT' if kept else 'DISCARDED'}: {why}")
    if kept and state["kept"] % cfg["check_every_kept"] == 0:
        check_against_start(run)


def run_tests(run: Run, n: int) -> tuple[dict, bool, str]:
    """The match stages in order; the first failure ends the round."""
    cfg = run.config
    cand, base = [str(run.binary("cand"))], [str(run.binary("best"))]
    fixed = referee.Limits(nodes=cfg["nodes"])
    fault = "an engine broke the rules or crashed"
    results: dict[str, dict] = {}

    r = results["screen"] = play_match(run, f"round-{n:04d}-screen", cand, base, fixed,
                                       run.take_openings(cfg["screen_games"] // 2))
    if r.get("faults"):
        return results, False, fault
    if r["score"] < 0.5:
        return results, False, "scored under 50% in the quick screen"

    r = results["match"] = play_match(run, f"round-{n:04d}-match", cand, base, fixed,
                                      run.take_openings(cfg["match_cap"] // 2), cfg["match_elo"])
    if r.get("faults"):
        return results, False, fault
    if r["boundary"] != "upper":
        return results, False, ("the match test rejected it" if r["boundary"] == "lower"
                                else "the match test reached its cap without a clear gain")

    if cfg.get("yardstick"):
        if "yardstick" not in run.state:
            run.state["yardstick"] = play_yardstick(run, f"round-{n:04d}-yardstick-best", base)
            run.save()
        old = run.state["yardstick"]
        r = results["yardstick"] = play_yardstick(run, f"round-{n:04d}-yardstick", cand)
        if r.get("faults"):
            return results, False, fault
        r["gain"] = round(score_elo(r["score"]) - score_elo(old["score"]), 1)
        if r["gain"] < -cfg["yardstick_drop"]:
            return results, False, "it scores worse against Stockfish than the best version does"

    timed = referee.Limits(base=cfg["timed_tc"][0], inc=cfg["timed_tc"][1])
    r = results["timed"] = play_match(run, f"round-{n:04d}-timed", cand, base, timed,
                                      run.take_openings(cfg["timed_cap"] // 2), cfg["timed_elo"])
    if r.get("faults"):
        return results, False, fault
    if r["boundary"] == "lower" or (r["boundary"] == "none" and r["score"] < 0.5):
        return results, False, "it loses strength when both sides get the same clock"
    return results, True, "passed every test"


def score_elo(score: float) -> float:
    score = min(max(score, 0.001), 0.999)
    return -400 * math.log10(1 / score - 1)


def yardstick(cfg: dict) -> list[str]:
    return [cfg["yardstick"], f"nodes:{cfg['yardstick_nodes']}"]


def play_yardstick(run: Run, label: str, engine: list[str]) -> dict:
    """`engine` against the yardstick. The openings come from the end of the working set and
    are the same every time, so that versions can be compared."""
    cfg = run.config
    fens = read_openings(run.hidden / "openings.epd")[-(cfg["yardstick_games"] // 2):]
    return play_match(run, label, engine, yardstick(cfg), referee.Limits(nodes=cfg["nodes"]), fens)


def write_sprt_record(run: Run, n: int, verdict: dict, entry: dict) -> None:
    """The match test in the repo's standard format, checked by lint_promotion.py."""
    cfg = run.config
    record = sr.build_record(
        verdict, experiment_id=f"loop-{run.name}/round-{n:04d}",
        baseline_id=f"loop-{run.name}/{entry['parent'][:12]}",
        candidate_id=f"loop-{run.name}/{entry['commit'][:12]}",
        elo0=cfg["match_elo"][0], elo1=cfg["match_elo"][1], alpha=0.05, beta=0.05,
        provenance={"engineSha": entry["candSha256"], "netSha": "none", "candArgs": [],
                    "baseArgs": [], "tc": f"nodes:{cfg['nodes']}", "nodes": cfg["nodes"],
                    "threads": 1, "openingsSha": sha256(run.hidden / "openings.epd")})
    out = run.dir / "results" / f"round-{n:04d}-sprt.json"
    out.parent.mkdir(exist_ok=True)
    out.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")


def check_against_start(run: Run) -> None:
    kept = run.state["kept"]
    r = play_match(run, f"check-{kept:04d}", [str(run.binary("best"))],
                   [str(run.binary("start"))], referee.Limits(nodes=run.config["nodes"]),
                   run.take_openings(run.config["check_games"] // 2))
    run.log({"event": "check", "kept": kept, "result": r})
    print(f"Best so far against the start: {describe(r)}")
    if r["score"] <= 0.5:
        print("WARNING: the kept changes do not add up to a gain. Stop and look before going on.")


def cmd_status(args) -> None:
    run = Run(args.run).load()
    s = run.state
    print(f"Round {s['round']} of {run.config['rounds']}, {s['kept']} kept, "
          f"best {s['best_commit'][:10]} on {s['branch']}")
    for line in run.ledger_path.read_text(encoding="utf-8").splitlines():
        e = json.loads(line)
        if e["event"] == "round":
            print(f"  {e['round']:3d} {'KEPT     ' if e['kept'] else 'discarded'} {e['message']} "
                  f"[{e['why']}]")
            for name, r in e["results"].items():
                print(f"        {name}: {describe(r)}")
        elif e["event"] == "check":
            print(f"      after {e['kept']} kept, best against start: {describe(e['result'])}")
        elif e["event"] == "final":
            for name, r in e["results"].items():
                print(f"  final {name}: {describe(r)}")


def final_plan(run: Run, stockfish: str | None) -> dict[str, tuple]:
    """Every match of the final test: name -> (engine, opponent, limits, openings)."""
    cfg = run.config
    sealed = run.sealed()
    best, start = [str(run.binary("best"))], [str(run.binary("start"))]
    flagship = [*start, "--nnue", str(REPO / "nets/matrix-raw.json"),
                "--nnue-cal", str(REPO / "nets/eval-cal.json"),
                "--helper-nnue", str(REPO / "nets/matrix-residual.json")]
    fixed = referee.Limits(nodes=cfg["nodes"])
    timed = referee.Limits(base=cfg["final_tc"][0], inc=cfg["final_tc"][1])
    short = sealed[:cfg["final_timed_games"] // 2]
    plan = {}
    if stockfish:
        pairs = cfg["anchor_games"] // 2
        engines = {"best": best, "flagship": flagship}
        for elo in sorted({e for levels in cfg["anchor_levels"].values() for e in levels}):
            opponent = [stockfish, "option:UCI_LimitStrength=true", f"option:UCI_Elo={elo}"]
            at = elo // 200 * pairs % len(sealed)
            openings = (sealed + sealed)[at:at + min(pairs, len(sealed))]
            for name, engine in engines.items():
                if elo in cfg["anchor_levels"][name]:
                    # The same time management as benchmarks/ANCHOR_2026-09-11.md.
                    plan[f"{name}_vs_sf{elo}"] = ([*engine, "--smarttime"], opponent, timed,
                                                  openings)
    if cfg.get("final_flagship", True):
        plan["best_vs_flagship"] = (best, flagship, fixed, short)
        plan["best_vs_flagship_clock"] = (best, flagship, timed, short)
    if cfg.get("yardstick"):
        for name, engine in (("best", best), ("start", start)):
            plan[f"{name}_vs_yardstick"] = (engine, yardstick(cfg), fixed,
                                            sealed[:cfg["yardstick_games"] // 2])
    plan["best_vs_start"] = (best, start, fixed, sealed[:cfg["final_games"] // 2])
    plan["best_vs_start_clock"] = (best, start, timed, short)
    return plan


def cmd_final(args) -> None:
    run = Run(args.run).load()
    if run.state["final_done"]:
        raise Refused("the final test was already run; its openings are no longer unseen")
    if run.state["best_commit"] == run.state["start_commit"]:
        raise Refused("no change was kept, so there is nothing to measure")
    if args.stockfish and not Path(args.stockfish).is_file():
        raise Refused(f"no Stockfish at {args.stockfish}")
    names = list(final_plan(run, args.stockfish))
    # Fix the list of matches before the first game. From here on no round can run, and an
    # interrupted test goes on with the matches it has not finished.
    if run.state.setdefault("final_matches", names) != names:
        raise Refused("this final test was started with a different set of matches")
    results = run.state.setdefault("final_results", {})
    run.save()

    played = 0
    for name, (engine, opponent, limits, openings) in final_plan(run, args.stockfish).items():
        if name not in results:
            if args.matches and played == args.matches:
                print("Stopping here as asked. Run final again for the remaining matches.")
                return
            played += 1
            results[name] = play_match(run, f"final-{name}", engine, opponent, limits, openings)
            run.save()
            print(f"{name}: {describe(results[name])}", flush=True)
    run.state["final_done"] = True
    run.save()
    run.log({"event": "final", "best": run.state["best_commit"], "results": results})
    for name, r in results.items():
        print(f"{name}: {describe(r)}")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)

    def command(name, fn, help_text):
        p = sub.add_parser(name, help=help_text)
        p.add_argument("--run", required=True, help="name of the run")
        p.set_defaults(fn=fn)
        return p

    p = command("init", cmd_init, "freeze the starting version and make the openings")
    p.add_argument("--start", default="HEAD", help="commit to start from")
    p.add_argument("--other-start", action="store_true",
                   help="allow a start that differs from start.json")
    p.add_argument("--set", action="append", metavar="KEY=JSON", help="override a setting")
    p = command("selfplay", cmd_selfplay, "record games of the current best version")
    p.add_argument("--games", type=int)
    p = command("round", cmd_round, "test the edits in the work folder, then keep or discard")
    p.add_argument("-m", "--message", required=True)
    command("status", cmd_status, "show every round so far")
    p = command("final", cmd_final, "measure the total gain on the sealed openings, once")
    p.add_argument("--stockfish")
    p.add_argument("--matches", type=int, help="stop after this many matches; run again for more")
    args = ap.parse_args(argv)
    try:
        args.fn(args)
    except Refused as e:
        print(f"Not run: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
