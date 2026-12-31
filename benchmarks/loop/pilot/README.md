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

The evaluation weights are the exact solution of a ridge regression (`fit/evaluation.py` at commit 698f341), and
the ordering table comes from a counting update (`fit/ordering.py`). Neither uses a neural
net, gradient descent or Stockfish.

## Final test

Openings no round had used; results are the new engine's score with 95% ranges.

| Opponent | Limit | Games | Score | Elo |
|---|---|---:|---:|---:|
| Flagship with its net | 40,000 nodes | 400 | 83.4% | +280 ± 43 |
| Flagship with its net | 10+0.1 | 400 | 79.5% | +235 ± 39 |
| Starting version | 40,000 nodes | 1,000 | 93.7% | +468 ± 39 |
| Starting version | 10+0.1 | 400 | 93.6% | +467 ± 65 |

Native Stockfish 16 with `UCI_LimitStrength`, 10+0.1, 200 games a match, both engines with
`--smarttime`:

| Stockfish level | New no-net engine | Flagship with its net |
|---:|---:|---:|
| 2200 | not planned | 51.5% |
| 2400 | 66.2% | 42.2% |
| 2600 | 53.5% | 29.0% |
| 2800 | 23.2% | 10.2% |
| 3000 | 11.2% | not planned |

**The new engine is about 2600 on this scale and the flagship about 2230 to 2330.** Two methods
give each figure:

| | Where it would score 50% (as in September) | Best fit over all four matches |
|---|---:|---:|
| New engine | 2623 | 2588 ± 27 |
| Flagship | 2232 | 2334 ± 30 |

The methods disagree because scores change more slowly between levels than the Elo formula
predicts, most of all for the flagship. The ranges cover chance in the games only. The results
are not comparable with the 2594 in `benchmarks/ANCHOR_2026-09-11.md`: that test did not record
its Stockfish version, used other openings and hardware, and adjudicated games early.

It ran four games at once on a 4-thread cloud machine. No game was lost on time and neither side
broke the rules. The match sizes were reduced before it began (see the note in `ledger.jsonl`).
The test ran in four parts because of a two-hour limit; one match, the flagship against 2600,
was cut off after 120 games at 30.0% and replayed in full. Raw totals are in `final.json`.
