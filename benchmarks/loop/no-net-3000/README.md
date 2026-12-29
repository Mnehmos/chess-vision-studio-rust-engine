# Run no-net-3000, 2026-12-29

The goal was 3000 with no neural net, on the scale the pilot used: native Stockfish 16 with
`UCI_LimitStrength`, 10+0.1. The run started from the pilot's final engine, which measured about
2600. Three of 30 rounds were used and all three were kept. Scores are wins-losses-draws against
the previous best version.

| Round | Change | 40,000 nodes a move | 3+0.06 |
|---|---|---|---|
| 1 | New search (`src/search/nonet.rs`) on faster board code | 104-1-7 (96.0%) | 88-1-3 (97.3%) |
| 2 | Evaluation with twice the terms (`src/eval/terms.rs`) | 127-44-57 (68.2%) | 108-33-54 (69.2%) |
| 3 | More selective search settings, evaluation refit on stronger games, material cache | 272-189-287 (55.5%) | 218-152-248 (55.3%) |

One change was tested outside the rounds, because rounds may not touch `src/bin/`: `uci.rs` now
splits its time into a target and a limit by default when no net is loaded. It scored 52-27-61
at 3+0.06 against the old flat budget. `--no-smarttime` turns it off.

The evaluation has 1,251 weights fitted by `fit/evalfit`, a logistic regression solved with
Newton's method on this engine's own games. No neural net, gradient descent or Stockfish game
was used. The search is used only when no net is loaded, so the flagship's search is unchanged;
`--no-nonet-search` goes back to the shared one.

## Final test

Openings no round had used, with 95% ranges.

| Opponent | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| Stockfish 16 at 2800 (older build, see below) | 10+0.1 | 300 | 207-56-37 | 75.2% | +192 ± 42 |
| Stockfish 16 at 3000 | 10+0.1 | 300 | 149-80-71 | 61.5% | +81 ± 35 |
| Stockfish 16 at 3190 | 10+0.1 | 300 | 89-121-90 | 44.7% | -37 ± 33 |
| Flagship with its net | 40,000 nodes | 200 | 199-0-1 | 99.8% | +1040 ± 341 |
| Flagship with its net | 10+0.1 | 200 | 199-0-1 | 99.8% | +1040 ± 341 |
| Pilot engine, the start of this run | 40,000 nodes | 400 | 391-2-7 | 98.6% | +742 ± 120 |
| Pilot engine, the start of this run | 10+0.1 | 200 | 199-0-1 | 99.8% | +1040 ± 341 |

**The engine passed 3000.** It is about 3090 on this scale. The best fit over all three
Stockfish matches is 3086 ± 21, and it would score 50% at about 3130 (a straight line between the
3000 and 3190 results). The ranges cover chance in the games only. The Elo figures against the
flagship and the pilot engine are too lopsided to be precise; read them as "hundreds of points".

No game in any match was lost on time or by an illegal move.

## What to know about these numbers

- **The 2800 match used an older build.** It was round 3's engine without the new clock handling,
  playing with the older `--smarttime` rule. This was found less than a minute into the 3000
  match, which was restarted with the right build before any score was read. Every other match
  used the final engine.
- The no-net engine has a fixed 64 MB table. Stockfish ran with its default 16 MB hash, as in
  the pilot.
- Stockfish's limited strength is a setting, not a rating measured here. 3190 is its maximum, and
  the full-strength program is far stronger.
- The matches against the flagship and the starting version were shortened before the first game,
  to 400 games at fixed nodes against the start and 200 for each of the others.
- The flagship was not measured against Stockfish again.
- Round 3's program was stopped by a file error after its last game. Its ledger entry was rebuilt
  from the saved games with the runner's own rules, and the runner is fixed.
- It ran four games at once on a 4-thread cloud machine.
