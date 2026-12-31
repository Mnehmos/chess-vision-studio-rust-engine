# Training the small net

`netfit` trains the net in `src/eval/net.bin`, which the no-net search (`src/search/nonet.rs`)
adds to its handcrafted evaluation. It learns only from this engine's own games. `--no-small-net`
turns the net off and leaves the no-net engine as it was.

One turn of the loop, on 4 threads:

```bash
# 1. Games of the current engine. Each run gives about 250,000 usable positions in 2 minutes.
cargo build --release --bin selfplay
target/release/selfplay --games 4000 --nodes 1500 --log-moves --threads 4 --seed 1 --out games-1.jsonl

# 2. A net on all the games so far, a few minutes.
cd fit/netfit && cargo build --release
target/release/netfit new.net --hidden 128 --base 1 --epochs 4 --mix 0 --mix-end 0.3 games-*.jsonl

# 3. Build it in, and play it against the previous engine before keeping it.
cp new.net ../../src/eval/net.bin
```

A net is worth trying when its held-out loss is lower than the old net's **on the same files**.
To get the old net's, run with `--epochs 0 --from OLD.net.raw` and read the `start` line. The held-out
games are chosen by line number, so they stay held out as files are added.

What the options do:

- `--base 1`: learn a correction to the handcrafted evaluation, not a whole evaluation.
- `--mix 0 --mix-end 0.3`: learn from the search's scores first and phase in the game's result.
- `--hidden`: 128 units. The engine reads the size from the file.

The build uses `target-cpu=native`, so a program built on one machine may not run on another.
