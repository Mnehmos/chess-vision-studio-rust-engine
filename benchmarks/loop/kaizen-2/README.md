# Run kaizen-2, 2026-12-30

Small steps from the final engine of [kaizen-1](../kaizen-1/README.md), under the same rules: no
neural net, no gradient descent, and only this engine's own games to learn from. New in this run,
every round also plays full-strength Stockfish 16 on 3,000 nodes a move, and a round is dropped if
that score falls by more than 10 Elo. Two of 30 rounds were used and one was kept.

| Round | Change | Previous version, 20,000 nodes | Stockfish, before and after | Previous version, 3+0.06 | |
|---|---|---|---|---|---|
| 1 | Evaluation refitted with 16,800 more self-play games | 1260-1182-1558 (51.0%) | not reached | not reached | dropped |
| 2 | Six search changes, with the refit of round 1 | 361-274-394 (54.2%) | 50.5% and 51.0% | 184-124-369 (54.4%) | kept |

Round 1 gained about 7 ± 8 Elo and reached the limit of 4,000 games without a verdict. The refit
went into round 2 as well, because the clock trials below gave it +12 ± 5 Elo. Round 2 proves the
two together, not the refit alone.

The six search changes: the table keeps the evaluation of positions it does not know, the
evaluation is corrected by the last two moves, advantages count for more while there is material
on the board, singular searches are shallower, quiet moves are cut off later, and two numbers for
pruning and history are smaller.

## Trials

38 search changes and the refit were tried in random halves at 1+0.02, 5,550 games in four batches.
The second set of 20 changes, tried after round 2, gave little: the best four (softer penalties
for captures, history and exchange losses in pruning, and a smaller margin when the opponent's
position got worse) add up to perhaps 10 Elo and did not get a round.

## Final test

**The new version beats its starting version by about 30 Elo in self-play, and a gain against
Stockfish is not shown.** All matches use openings no round had seen; ranges are 95%.

| Match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| New against starting version | 20,000 nodes | 1,000 | 348-263-389 | 54.2% | +30 ± 17 |
| New against starting version | 10+0.1 | 400 | 103-80-217 | 52.9% | +20 ± 23 |
| New against full Stockfish on 3,000 nodes | 20,000 nodes | 1,200 | 486-433-281 | 52.2% | +15 ± 17 |
| Starting version against the same | 20,000 nodes | 1,200 | 480-447-273 | 51.4% | +10 ± 17 |

Against Stockfish the difference is +6 ± 24 Elo. The gain at 10+0.1 is likely, but 400 games do
not rule out zero.

## What was learned

- **The settings are close to a local best.** Of 38 changes, few were worth more than 5 Elo.
  Larger gains need new knowledge in the evaluation or a different search idea.
- **More games of the same kind now add little.** 16,800 more moved the evaluation by about 7 to
  12 Elo.
- **The Stockfish check guards against losses but cannot confirm small gains.** With 1,200 games a
  side it resolves about 24 Elo.
- The limited-strength Stockfish 3190 match was not repeated, because 400 games could not show a
  change this small.

## Outside the rounds

- An entry that holds only an evaluation no longer replaces an entry that another thread stored
  first. With one thread, which is what every match used, the search is identical node for node.
- The test that compares the scores of one and four threads now searches to depth 8, not 5. At
  depth 5 the new version failed it often: one line decides the score of that position there, and
  whether a thread sees it in time is chance. No single change of round 2 caused it. Over eight
  positions, 200 runs each, scores more than 60 centipawns apart were 16 at depth 5, 0 at depth 8
  and 1 at depth 10, against 0, 4 and 2 for the starting version.
