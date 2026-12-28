# Pilot run, 2026-12-27 and 28

Five of 30 rounds were used and four changes were kept. Elo figures are gains over the
previous best version, with 95% ranges. "Equal nodes" is 40,000 nodes a move; "equal time" is
3+0.06.

| Round | Change | Equal nodes | Equal time | |
|---|---|---|---|---|
| 1 | Order quiet moves with a table learned from self-play | +85 ± 32 | +55 ± 28 | kept |
| 2 | Add evaluation terms solved from self-play games | +323 ± 83 | +363 ± 94 | kept |
| 3 | Refit the evaluation with 5,000 games by the round 2 engine | +67 ± 28 | +73 ± 32 | kept |
| 4 | Refit the evaluation with 14,000 games by the round 2 and 3 engines | +55 ± 25 | +43 ± 24 | kept |
| 5 | Refit the ordering table and double its weight | -8 ± 30 (screen) | not played | discarded |

The evaluation weights are the exact solution of a ridge regression (`fit/evaluation.py`), and
the ordering table comes from a counting update (`fit/ordering.py`). Neither uses a neural
net, gradient descent or Stockfish.

## Final test (unfinished)

Native Stockfish 16 with `UCI_LimitStrength`, 10+0.1, 200 games a match, sealed openings, both
engines with `--smarttime`, 4 games at once on a 4-thread cloud machine.

| Stockfish level | New no-net engine | Flagship with its net |
|---:|---:|---:|
| 2200 | not planned | 51.5% |
| 2400 | 66.2% | 42.2% |
| 2600 | 53.5% | stopped after 120 of 200 games |
| 2800, 3000 | not played | not played |

Fitted over the finished matches, that is about 2575 ± 35 for the new engine and 2275 ± 35 for
the flagship. The ranges cover chance in the games only. These are not comparable with the 2594
in `benchmarks/ANCHOR_2026-09-11.md`: that test did not record its Stockfish version, used other
openings and hardware, and adjudicated games early.

The test stopped at the cloud workspace's two-hour limit. The sizes of the remaining matches
were reduced before it began; `ledger.jsonl` has the note. Finished matches are in
`final-partial.json`.
