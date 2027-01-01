# Diamondback

The chess engine of this repository in [Rattle](https://github.com/anthropics/rattle), Anthropic's Rust-like language with proofs. It speaks UCI. It has the architecture of the Rust engine: the search of `src/search/nonet.rs`, the handcrafted evaluation of `src/eval/terms.rs`, and the small neural net of `src/eval/net.rs`, all with the same weights. Given the same position and depth, the two find the same move, score and line after the same number of positions.

## What is proved

`bazel build //engine:diamondback` fails unless every proof checks.

- **Memory safety** of the whole program. The engine's files are in Rattle's Rust dialect, so a bad index or an overflow would stop the program instead of corrupting it. That it never stops this way is tested, not proved.
- **The clock** (`promises/src/lib.rt`, `budget`): the time it plans for a move is never more than half of what is left, once a 15 ms margin is taken off. This is about the plan. How fast the machine answers isn't covered.
- **The move** (`allowed`): the move that it prints is in the list of legal moves, and it prints one whenever that list isn't empty. That the list itself follows the rules of chess is tested by move counts, not proved.

Rattle is an unaudited research preview with [known holes](https://github.com/anthropics/rattle/blob/main/rattle/docs/THREAT_MODEL.md), and the compiler used here was an unofficial prebuilt one. Its SHA-256 is `f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0`, which several people have published for commit `3237c149`.

## Building

It needs x86-64 Linux with AVX2, and a checkout of Rattle beside this repository with its compiler at `rattle/build/rattle`. `MODULE.bazel` has the path.

```sh
./build.sh diamondback                # about a second, with no proofs
bazel build //engine:diamondback      # with proofs: 12 minutes the first time on 4 cores, then a minute or two
./test.sh bazel-bin/engine/diamondback
```

The net is a file of its own, because Rattle can't build one of 6 MB into a program. The engine looks for `net.bin` in its own folder. `build.sh` puts it there, and for the Bazel build it is `cp ../src/eval/net.bin` to wherever you keep the program. Without it, or with the UCI option `Net` set to `none`, it plays on the handcrafted evaluation alone and says so.

`same.py` compares it with the Rust engine:

```sh
./same.py ./diamondback ../target/release/uci 'depth 14' 60
```

## What differs from the Rust engine

- No `unsafe` code. Line attacks are worked out from the nearest blockers instead of looked up with a BMI2 instruction, and nothing is fetched ahead of time or kept in large memory pages, since Rattle has none of these.
- No endgame tablebases, pondering, opening book or the older net's search.
- The clock plan is the same, but is computed by the proved function.
- It searches about 90% as many positions a second: 660,000 against 730,000 on one core of a 2.6 GHz Xeon.

After the weights of the Rust engine change, run `weights.py` and build again.

## Strength

With 16 MB each, at 2 seconds and 0.02 a move unless noted:

| Against | Games | Won, drawn, lost | Score |
|---|---|---|---|
| The Rust engine, same net | 200 | 45, 98, 57 | 47.0% |
| Diamondback 0.1, which had a smaller design of its own | 40 | 35, 4, 1 | 92.5% |
| Stockfish 16 at `UCI_Elo` 3190, 3 seconds and 0.03 a move | 60 | 32, 24, 4 | 73.3% |

The last two are from a build that was about 5% slower. Stockfish's setting is calibrated for longer games, so that row isn't a rating. `match.py` plays such matches.
