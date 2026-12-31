# Run kaizen-1, 2026-12-30

Small steps from the final engine of [no-net-3000](../no-net-3000/README.md), each kept only if
games proved it. Four of 30 rounds were used and three were kept. Scores are wins-losses-draws
against the previous best version. The rules are the same: no neural net, no gradient descent,
and only this engine's own games to learn from.

| Round | Change | 20,000 nodes a move | 3+0.06 | |
|---|---|---|---|---|
| 1 | 750 more evaluation terms: pawn pairs, side to move, pins, attackers. Refit with 14,000 new games | 390-301-377 (54.2%) | 229-168-358 (54.0%) | kept |
| 2 | Search changes and retuned numbers, chosen at 8,000 nodes | 56% | 49.6% of 480 | dropped |
| 3 | Piece-square values by king zone. Refit with 17,000 more games | 416-325-382 (54.1%) | 356-300-594 (52.2%) | kept |
| 4 | The parts of round 2 that held up on a clock, and more time when the choice or score is unsettled | 375-288-444 (53.9%) | 279-220-455 (53.1%) | kept |

Round 2 was stopped by hand on equal clocks and counted as dropped, so its totals are the last
ones printed.

## What was learned

- **Try many changes at once.** Each game gave each side a random half
  of the changes, and least squares then gave the effect of each. 8,000 fast games measured 24 changes to
  about ±3 Elo each. One at a time, that takes many times more games.
- **Short searches flatter search changes.** The round 2 bundle gained about 42 Elo at 20,000
  nodes and nothing measurable at 3+0.06. Round 4 was chosen from games at 1+0.02 instead.
- **More self-play data still helps.** The same king-zone terms gained about 6 Elo in trials
  before the extra 17,000 games and about 26 after. Leaving out the older, weaker games made
  the fit worse.

## Final test

**The gain is real but smaller than self-play says.** Against its own starting version the new
engine is about 65 Elo stronger at 10+0.1. Against full-strength Stockfish on a fixed budget it
gains about 50. Against limited Stockfish at 10+0.1, the scale of the earlier runs, no gain
shows, though 400 games cannot rule out one of up to about 30 Elo.

Against the starting version, on openings no round had used, with 95% ranges:

| Limit | Games | W-L-D | Score | Elo |
|---|---:|---:|---:|---:|
| 20,000 nodes | 1,000 | 465-202-333 | 63.1% | +94 ± 18 |
| 10+0.1 | 400 | 142-68-190 | 59.2% | +65 ± 25 |

Both versions against native Stockfish 16, each pair on the same openings and machine:

| Stockfish | Limit | Games each | Starting version | New version | Difference |
|---|---|---:|---:|---:|---:|
| Limited to 3190 | 10+0.1 | 400 | 131-167-102 (45.5%) | 121-172-107 (43.6%) | -13 ± 41 Elo |
| Full strength, 3,000 nodes | 20,000 nodes for this engine | 1,200 | 405-518-277 (45.3%) | 482-422-296 (52.5%) | +50 ± 24 Elo |

The match of the starting version against 3190 and both fixed-node matches were added after the
final test, because its Stockfish score had not improved. The fixed-node ones use development
openings that the quick trials had also used. Raw totals are in `final.json` and `extra.json`.

## What to know about these numbers

- The starting version scored 44.7% against 3190 in the previous run and 45.5% here, on a
  different processor.
- The no-net engine has a fixed 64 MB table; Stockfish ran with its default 16 MB.
- The rounds ran three games at once and the final test four, on a 4-thread cloud machine.
- The final test was restarted once after 8 minutes, before any score was shown (see the ledger).
- The flagship was not played again.
- The rounds measure progress only against the engine's own previous version. The next run
  should also track the full-strength Stockfish score at fixed nodes, for measurement only.
