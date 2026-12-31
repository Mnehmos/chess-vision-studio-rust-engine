"""Tests for the loop runner and referee. Needs python-chess, no engine build:
    python benchmarks/loop/test_loop.py
"""
from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import chess

sys.path.insert(0, str(Path(__file__).resolve().parent))
import loop  # noqa: E402
import referee  # noqa: E402
from referee import EngineFault, Job, Limits, play_game  # noqa: E402

START = chess.STARTING_FEN


class Scripted:
    """Stands in for an engine: plays the given moves, then the first legal one."""

    def __init__(self, *moves, delay=0.0):
        self.moves = list(moves)
        self.delay = delay

    def new_game(self):
        pass

    def best_move(self, position, go):
        referee.time.sleep(self.delay)
        if self.moves:
            move = self.moves.pop(0)
            if isinstance(move, Exception):
                raise move
            return move
        fen, _, moves = position.removeprefix("position fen ").partition(" moves ")
        board = chess.Board(fen)
        for uci in moves.split():
            board.push_uci(uci)
        return next(iter(board.legal_moves)).uci()


class Referee(unittest.TestCase):
    nodes = Limits(nodes=1)

    def test_checkmate_is_scored_from_the_candidate_side(self):
        loser, winner = ["f2f3", "g2g4"], ["e7e5", "d8h4"]
        r = play_game(Scripted(*loser), Scripted(*winner), Job(0, START, True), self.nodes)
        self.assertEqual((r.score, r.reason, r.fault), (0.0, "checkmate", None))
        r = play_game(Scripted(*winner), Scripted(*loser), Job(0, START, False), self.nodes)
        self.assertEqual((r.score, r.reason), (1.0, "checkmate"))

    def test_an_engine_can_have_its_own_node_budget(self):
        sent = []
        engine = referee.Engine.__new__(referee.Engine)
        engine.own_nodes, engine.send = 3000, sent.append
        engine.wait_for = lambda token: "bestmove e2e4"
        engine.best_move("position startpos", "go nodes 20000")
        engine.best_move("position startpos", "go wtime 1 btime 1 winc 0 binc 0")
        self.assertEqual(sent[1::2], ["go nodes 3000", "go wtime 1 btime 1 winc 0 binc 0"])

    def test_repetition_is_a_draw(self):
        a, b = ["g1f3", "f3g1"] * 3, ["g8f6", "f6g8"] * 3
        r = play_game(Scripted(*a), Scripted(*b), Job(0, START, True), self.nodes)
        self.assertEqual((r.score, r.reason, len(r.moves)), (0.5, "repetition", 8))

    def test_illegal_moves_and_crashes_lose_and_are_reported(self):
        r = play_game(Scripted("e2e5"), Scripted(), Job(0, START, True), self.nodes)
        self.assertEqual((r.score, r.fault), (0.0, "cand"))
        r = play_game(Scripted(), Scripted(EngineFault("gone")), Job(0, START, True), self.nodes)
        self.assertEqual((r.score, r.fault), (1.0, "base"))
        r = play_game(Scripted("0000"), Scripted(), Job(0, START, True), self.nodes)
        self.assertEqual(r.fault, "cand")

    def test_overstepping_the_clock_loses_without_being_a_fault(self):
        r = play_game(Scripted(delay=0.05), Scripted(), Job(0, START, True), Limits(base=0.01))
        self.assertEqual((r.score, r.reason, r.fault), (0.0, "time forfeit", None))


def result(score, boundary="none", faults=None):
    return {"score": score, "boundary": boundary, **({"faults": faults} if faults else {})}


class Rounds(unittest.TestCase):
    def run_with(self, *stages):
        run = mock.Mock(config=dict(loop.DEFAULTS))
        run.binary.return_value = "uci"
        with mock.patch.object(loop, "play_match", side_effect=stages):
            return loop.run_tests(run, 1)

    def test_kept_only_when_every_stage_passes(self):
        good = [result(0.55), result(0.54, "upper"), result(0.52, "upper")]
        self.assertTrue(self.run_with(*good)[1])
        self.assertTrue(self.run_with(*good[:2], result(0.5, "none"))[1])

    def test_each_stage_can_end_the_round(self):
        up = result(0.54, "upper")
        for stages in ([result(0.49)],
                       [result(0.55), result(0.51, "none")],
                       [result(0.55), result(0.47, "lower")],
                       [result(0.55), up, result(0.47, "lower")],
                       [result(0.55), up, result(0.499, "none")],
                       [result(0.9, faults=["cand: illegal move"])],
                       [result(0.55), result(0.9, "upper", ["base: gone"])]):
            results, kept, _ = self.run_with(*stages)
            self.assertFalse(kept, stages)
            self.assertEqual(len(results), len(stages))

    def test_only_engine_source_may_change(self):
        for path in ("src/search/ordering.rs", "src/eval/tables/quiet.json", "fit/fit.py"):
            self.assertTrue(loop.path_allowed(path), path)
        for path in ("benchmarks/loop/loop.py", "nets/matrix-raw.json", "tests/perft.rs",
                     "Cargo.toml", "build.rs", "src/bin/uci.rs", "src/eval/nnue.rs"):
            self.assertFalse(loop.path_allowed(path), path)

    def test_openings_never_repeat_within_a_test(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = loop.Run("t")
            run.dir = run.hidden = Path(tmp)
            (run.hidden / "openings.epd").write_text("".join(f"p{i}\n" for i in range(10)))
            run.state = {"opening_cursor": 0}
            self.assertEqual(run.take_openings(7), [f"p{i}" for i in range(7)])
            second = run.take_openings(7)
            self.assertEqual(second[:4], ["p7", "p8", "p9", "p0"])
            self.assertEqual(len(set(second)), 7)
            with self.assertRaises(loop.Refused):
                run.take_openings(11)

    def test_settings_are_validated(self):
        self.assertEqual(loop.make_config(["rounds=5"])["rounds"], 5)
        for bad in ("typo=1", "screen_games=3", "openings=100", "sealed_openings=10"):
            with self.assertRaises(loop.Refused):
                loop.make_config([bad])

    def test_margin_matches_the_planned_final_test(self):
        # 4,000 games at a 16% draw rate resolve about 10 Elo.
        scores = [1.0] * 1680 + [0.0] * 1680 + [0.5] * 640
        self.assertAlmostEqual(loop.elo_margin(scores), 9.9, delta=0.2)


class Final(unittest.TestCase):
    def test_an_interrupted_final_goes_on_with_unfinished_matches(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = loop.Run("t")
            run.dir, run.ledger_path = Path(tmp), Path(tmp) / "ledger.jsonl"
            run.config = dict(loop.DEFAULTS)
            run.state = {"final_done": False, "best_commit": "b", "start_commit": "a"}
            run.load = lambda: run
            args = mock.Mock(run="t", stockfish=None, matches=None)
            won = {"wins": 1, "losses": 0, "draws": 0, "score": 1.0, "games": 1,
                   "elo": None, "eloMargin95": None}
            played = []

            def play(run, label, *rest):
                played.append(label)
                if len(played) == 2:
                    raise KeyboardInterrupt
                return dict(won)

            plan = {n: ([], [], None, []) for n in ("x", "y")}
            with mock.patch.object(loop, "Run", lambda name: run), \
                    mock.patch.object(loop, "final_plan", lambda *a: plan), \
                    mock.patch.object(loop, "play_match", play), mock.patch("builtins.print"):
                with self.assertRaises(KeyboardInterrupt):
                    loop.cmd_final(args)
                self.assertFalse(run.state["final_done"])
                with self.assertRaises(loop.Refused):
                    loop.cmd_round(args)
                loop.cmd_final(args)
                self.assertEqual(played, ["final-x", "final-y", "final-y"])
                with self.assertRaises(loop.Refused):
                    loop.cmd_final(args)



class Yardstick(unittest.TestCase):
    def decide(self, best, cand):
        """Whether a candidate that passes everything else is kept."""
        run = mock.Mock(config={**loop.DEFAULTS, "yardstick": "sf"}, state={}, hidden=Path("."))
        run.binary = lambda version, name="uci": Path(version)

        def play(run, label, engine, *rest):
            score = {"yardstick": cand, "best": best}.get(label.split("-")[-1], 0.6)
            return {"score": score, "boundary": "upper"}

        with mock.patch.object(loop, "play_match", play), \
                mock.patch.object(loop, "read_openings", lambda path: ["x"] * 2000):
            return loop.run_tests(run, 1)

    def test_a_clear_loss_against_the_yardstick_discards_the_change(self):
        results, kept, _ = self.decide(best=0.50, cand=0.45)
        self.assertFalse(kept)
        self.assertNotIn("timed", results)

    def test_a_small_loss_or_a_gain_goes_on(self):
        self.assertTrue(self.decide(best=0.50, cand=0.49)[1])
        self.assertTrue(self.decide(best=0.50, cand=0.55)[1])


if __name__ == "__main__":
    unittest.main()
