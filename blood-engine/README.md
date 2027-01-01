# Sanguine

A chess engine written from scratch in [Blood](https://blood-lang.org), the pre-alpha systems
language from [anomalyco/blood](https://github.com/anomalyco/blood). Plays standard chess over UCI.

## Build and run

Needs Blood 0.0.30 and Clang 16 or newer. Blood has no backward compatibility yet, so other
versions may refuse the source.

```sh
blood build -o sanguine     # release build
blood test                  # move counts, incremental state, evaluation symmetry, mates
./sanguine bench            # fixed-depth search: nodes and speed
```

Add `./sanguine` as a UCI engine in Cute Chess, En Croissant, Arena or any other UCI program.
Options: `Hash` (MB), `Threads`, `Move Overhead` (ms). Extra commands: `perft N`, `eval`.

The default build needs AVX2 and BMI2 (Intel Haswell, AMD Zen). Sliding attacks use the `pext`
instruction, which is slow on AMD Zen 1 and 2.

## Where things are

| File | What |
|---|---|
| `tables.blood` | Board geometry and slider lookup |
| `position.blood` | Board state, hashing, making moves, FEN |
| `movegen.blood` | Strictly legal move generation, perft |
| `see.blood` | Static exchange evaluation |
| `eval.blood` | Evaluation features; the same code scores and traces for fitting |
| `weights.blood` | 621 pairs of fitted weights (generated) |
| `tt.blood` | Lock-free shared transposition table |
| `search.blood` | Principal variation search and its pruning |
| `main.blood` | UCI, time control, threads |
| `tune/` | Scripts that fit the weights |

## The evaluation weights

They started from plain piece values and were fitted to 2 million quiet positions from the
self-play games of the chess-vision-studio Rust engine (game result mixed with that engine's
search score). No Stockfish data was used. To refit from `.jsonl.gz` records:

```sh
python3 tune/extract.py work/p1 games/*.jsonl.gz
./sanguine trace < work/p1.fen > work/p1.tr
python3 tune/fit.py weights.blood work/p1
```

## Strength

About 2850 on the scale of Stockfish 16 at limited strength, one thread, 64 MB, 10 s + 0.1 s a
game: 43.1% of 80 games against Stockfish held to 2900 (29 wins, 11 draws, 40 losses; -48 +- 76
Elo). Four threads scored 83% of 30 fast games against one. Speed is 1.2 million nodes a second
on one 2.6 GHz Xeon core.

No crash, illegal move or time loss occurred in those games or 220 faster ones. Not tested:
macOS, Windows, AMD and graphical chess programs.
