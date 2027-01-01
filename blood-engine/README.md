# Sanguine

The chess-vision-studio Rust engine, rewritten in [Blood](https://blood-lang.org), the pre-alpha
systems language from [anomalyco/blood](https://github.com/anomalyco/blood). Plays standard chess over UCI.

It is a port, not a lookalike: at the same depth or node limit, with the same table size, it
searches exactly the positions the Rust engine searches and returns the same move, score and line.

## Build and run

Needs Blood 0.0.30 and Clang 16 or newer. Blood has no backward compatibility yet, so other
versions may refuse the source.

```sh
blood build -o sanguine     # release build
blood test                  # nine tests, among them six searches compared with the Rust engine
./sanguine bench            # fixed-depth search: nodes and speed
```

Add `./sanguine` as a UCI engine in Cute Chess, En Croissant, Arena or any other UCI program.
Options: `Hash` (MB), `Threads`, `Move Overhead` (ms). Extra commands: `perft N`, `eval`.

The default build needs AVX2 and BMI2 (Intel Haswell, AMD Zen). Sliding attacks use the `pext`
instruction, which is slow on AMD Zen 1 and 2.

## Where things are

| File | What | In the Rust engine |
|---|---|---|
| `tables.blood` | Board geometry and slider lookup | `attacks.rs` |
| `position.blood` | Board state, hashing, making moves, FEN | `position.rs` |
| `movegen.blood` | Staged move generation, legality, perft | `movegen.rs` |
| `see.blood` | Static exchange evaluation | `see.rs` |
| `eval.blood` | Handcrafted evaluation | `eval/terms.rs` |
| `net.blood` | Small neural net added to it, with running sums | `eval/net.rs` |
| `quiet_prior.blood` | Learned rating of quiet moves | `search/quiet_prior.rs` |
| `tt.blood` | Lock-free shared transposition table | `search/nonet.rs` |
| `search.blood` | Search, move picking, histories, time use | `search/nonet.rs` |
| `main.blood` | UCI, clock, threads | `bin/uci.rs` |
| `weights.blood`, `netdata.blood` | Weights (generated) | `terms-net.bin`, `quiet_prior.bin`, `net.bin` |
| `tools/pack.py` | Makes the two weight files | |

The weights are the Rust engine's own, trained on its self-play games without Stockfish data. They
are built into the program. After the Rust engine gets new ones of the same layout:

```sh
python3 tools/pack.py ../src
```

The net may also change its hidden size. Any other change to the Rust engine has to be ported by
hand; `engine_tests.blood` fails until the trees match again.

Left out: endgame tablebases, which need a C library, the opening book and the older, larger nets.
Differences: a position is copied for each move instead of being changed and restored, memory is
not backed by large pages, and progress is printed after each iteration.

## Checked against the Rust engine

With the Rust engine of commit f9c5b57, one thread, 64 MB:

- evaluation: the same score, handcrafted and with the net, in 200,162 positions;
- search: the same move, score, node count and line in 945 searches, of depth 1 to 17 or 60,000
  nodes;
- whole games, 15,000 nodes a move with everything learned carried over: the same in all 4,903
  moves;
- speed: 925,000 nodes a second against 821,000 on one 2.6 GHz Xeon core.

## Strength

One thread, 64 MB, own random openings played from both sides:

| Opponent | Time | Games | Score | Elo |
|---|---|---|---|---|
| Rust engine | 2 s + 0.02 s and 1 s + 0.01 s | 220 | 53.0% | level, +21 |
| Sanguine 0.1 | 1 s + 0.01 s | 60 | 95.0%, no loss | far ahead |
| Stockfish 16 held to 3190, its limited-strength maximum | 10 s + 0.1 s | 48 | 63.5% | +97 +- 53 |

Four threads scored 70% of 30 games at 1 s + 0.01 s against one. No crash, illegal move or time
loss occurred. Not tested: macOS, Windows, AMD and graphical chess programs.

Version 0.1 was a separate design with its own evaluation and no net, about 2850 on the Stockfish
scale; it is in this folder's git history.
