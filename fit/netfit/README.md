# Training the small net

`netfit` trains the net in `src/eval/net.bin`, which is the whole evaluation of the search in
`src/search/nonet.rs`. It learns from this engine's own games, and since
2027-01-02 also from Stockfish's scores for some of their positions. `--no-small-net` turns the net
off and brings back the handcrafted evaluation.

One turn of the loop, on 4 threads:

```bash
# 1. Games of the current engine. Each run gives about 250,000 usable positions in under a minute.
cargo build --release --bin selfplay
target/release/selfplay --games 4000 --nodes 700 --log-moves --threads 4 --seed 1 --out games-1.jsonl

# 2. A net on all the games so far. Hours for 100 million positions, minutes for a few.
cd fit/netfit && cargo build --release
target/release/netfit new.net --hidden 256 --epochs 4 --batch 65536 --mix 0 --mix-end 0.3 games-*.jsonl

# 3. Build it in, and play it against the previous engine before keeping it.
cp new.net ../../src/eval/net.bin
```

A net is worth trying when its held-out loss is lower than the old net's **on the same files**.
To get the old net's, run with `--epochs 0 --from OLD.net.raw` and read the `start` line. The held-out
games are chosen by line number, so they stay held out as files are added.

`netfit check new.net games-*.jsonl` gives the held-out loss as the engine's own code computes it. Run
it after any change to `src/eval/net.rs`: it should match what training printed to about 0.0001.

What the options do:

- `--batch 65536`: about twice as fast as the usual 16384, and what we use.
- `--mix 0 --mix-end 0.3`: learn from the search's scores first and phase in the game's result.
- `--hidden`: 256 units. 384 were at least 4% slower and 512 about 19%. The engine reads the size from the file.
- `--from OUT.net.raw`: go on from an earlier net.
- `--decay`: shrink what each input weight does not share with the other king zones and piece states.
- `--rows FILE --soft 0.7`: learn from other nets as well, as below.

## Teaching

A net also learns from better but slower nets. Their mean answer becomes part of the target:

```bash
target/release/netfit teach taught.rows A.net,B.net games-*.jsonl
target/release/netfit new.net --hidden 256 --epochs 4 --batch 65536 --rows taught.rows --soft 0.7 games-*.jsonl
```

The rows take about 80 bytes a position of disk and memory. The games are still named in the second
command because the held-out positions come from them. Results: [kaizen-net](../../benchmarks/loop/kaizen-net/README.md).

## Stockfish's scores

The present net had two more steps. First two short rounds on 6 million positions from the newest
games, with the scores of Stockfish 16 in place of the engine's own.

```bash
python3 stockfish_scores.py STOCKFISH 2000 games-1.jsonl scored-1.jsonl     # one process a core
target/release/netfit new.net --hidden 256 --epochs 2 --rate 0.0004 --mix 0.1 --mix-end 0.3 \
  --decay 0.5 --from OLD.net.raw scored-*.jsonl
```

Then three rounds on all 158 million positions and as many neighbours, with Stockfish 16's own judgment of
each position, without any search, as the teacher. The rows were written by `teach` with its `ask` changed to
call Stockfish's net through a small library built from Stockfish's sources. That library is not in
this repository. The score is the net's, in centipawns from the side to move, times 0.9.

```bash
target/release/netfit newer.net --hidden 256 --epochs 3 --batch 65536 --rate 0.0008 --mix 0 --mix-end 0.3 \
  --decay 0.5 --soft 0.9 --parts 2 --rows judged.rows --from new.net.raw games-*.jsonl
```

Results: [stockfish-scores](../../benchmarks/loop/stockfish-scores/README.md).

The build uses `target-cpu=native`, so a program built on one machine may not run on another.
