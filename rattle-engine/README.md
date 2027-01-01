# Diamondback

A chess engine written from scratch in [Rattle](https://github.com/anthropics/rattle), Anthropic's Rust-like language with proofs. It speaks UCI, and shares no code with the Rust engine in this repository.

## What is proved

`bazel build //engine:diamondback` fails unless every proof checks.

- **Memory safety** of the whole program. The engine's files are in Rattle's Rust dialect, so a bad index or an overflow would stop the program instead of corrupting it. That it never stops this way is tested, not proved.
- **The clock** (`promises/src/lib.rt`, `budget`): the time it plans for a move is never more than half of what is left, once a 20 ms margin is taken off. This is about the plan. How fast the machine answers isn't covered.
- **The move** (`allowed`): the move that it prints is in the list of legal moves, and it prints one whenever that list isn't empty. That the list itself follows the rules of chess is tested by move counts, not proved.

Rattle is an unaudited research preview with [known holes](https://github.com/anthropics/rattle/blob/main/rattle/docs/THREAT_MODEL.md), and the compiler used here was an unofficial prebuilt one. Its SHA-256 is `f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0`, which several people have published for commit `3237c149`.

## Building

It needs x86-64 Linux with AVX2, and a checkout of Rattle beside this repository with its compiler at `rattle/build/rattle`. `MODULE.bazel` has the path.

```sh
./build.sh diamondback                # about a second, with no proofs
bazel build //engine:diamondback      # with proofs: 12 minutes the first time on 4 cores, then seconds
./test.sh bazel-bin/engine/diamondback
```

## How it plays

- **Board**: bitboards. Sliding attacks are computed from the nearest blockers, with no large tables.
- **Search**: iterative deepening with a transposition table, null moves, late move reductions, futility and exchange pruning, singular extensions, and history that also corrects the evaluation.
- **Evaluation**: 571 weights for material, squares, mobility, pawns, king safety and threats. `tune/main.rs`, a Rust tool, fitted them to 1.86 million of this project's own self-play positions.

It searches about 1.1 million positions a second on one core of a 2.6 GHz Xeon, where `rustc` gives 1.1 million for the same source.

## Strength

Against Stockfish 16 held to a rating by `UCI_Elo`, at 3 seconds and 0.03 a move, with 16 MB each:

| Stockfish at | Games | Won, drawn, lost | Score |
|---|---|---|---|
| 2600 | 16 | 8, 6, 2 | 69% |
| 2700 | 40 | 20, 13, 7 | 66% |
| 2800 | 30 | 5, 13, 12 | 38% |

So it is somewhere around 2750 on that scale, with a wide margin. The first and last rows are from a build without proofs, which searches the same number of positions. `match.py` plays such matches.
