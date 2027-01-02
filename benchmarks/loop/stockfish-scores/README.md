# A net taught with Stockfish's scores, 2027-01-02

The net of [net-alone](../net-alone/README.md) learned only from this engine's own games and scores.
One more round of that gained nothing. This net went on from it with the scores of
Stockfish 16 for 6 million positions from those games. **The engine is no longer purely
self-taught.** The search is unchanged, and so is the play with `--no-small-net`.
This was not a run of the loop, whose rules exclude nets.

## Result

One thread and 64 MB of hash a side, four games at a time, on the openings of development.
Ranges are 95%.

| Match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| New net against the net-alone engine | 1+0.02 | 1,000 | 349-212-439 | 56.9% | +48 ± 16 |
| New net against its twin | 5,000 nodes | 2,000 | 753-594-653 | 54.0% | +28 ± 12 |
| The twin against the net-alone engine | 1+0.02 | 1,000 | 273-268-459 | 50.2% | +2 ± 16 |

The twin was trained in the same way on the same positions, but with the engine's own scores. It
gained nothing, so the gain comes from Stockfish's scores and not from the extra training.

Against full Stockfish 16 at 10+0.1, on 150 sealed openings not used before, the new net scored
23.0% of 300 games (11-173-116, -210 Elo, range -243 to -180). The net-alone engine scored
18.2% of 300 (-261) the day before, but on other openings, so the two do not compare exactly.

## How it was made

1. 6.4 million quiet positions were drawn from the 20 million of the newest self-play games.
2. Stockfish 16 searched each for 2,000 nodes: about 1,700 positions a second on four cores, an
   hour in all. 6.1 million were left for training after mates, very high scores and the held-out part.
3. The net-alone net was trained on them for two short rounds, half a minute in all.

The commands are in [fit/netfit](../../../fit/netfit/README.md).

## Tried and dropped

- **More self-play alone.** 20 million more positions, two retrained teachers and three more rounds:
  50.4% of 1,500 games on a clock (+3 ± 12).
- **New search settings.** 21 settings were tried in random halves over 18,000 games at 5,000 nodes, and 11 got
  new values. On a clock they scored 49.4% of 2,000 games (-5 ± 11).
- **Twice as many of Stockfish's scores.** Against the new net, three rounds on 12 million positions
  scored 47.3% of 2,000 games on a clock. One and two rounds scored 48.5% to 49.0% of
  2,000 games each at 5,000 nodes.
- **Passing the scores on through slower nets.** Two slower nets learned from 12 million of
  Stockfish's scores, labelled all 158 million positions and taught the fast net: 51.1% of 2,000 games
  on a clock against the new net (+8 ± 11). With the last step above on top: 50.1% of 2,000 (+1 ± 12).

## Lessons

- **How well scores predict the results of self-play says little about how well they teach.** By that
  measure Stockfish at 2,000 nodes was level with the engine's own scores at 700. Searching
  longer, with either engine, did not improve it.
- **A better fit was not a stronger engine.** Those two nets predict Stockfish's scores on held-out
  positions better than the new net (a loss of 0.5147 and 0.5136 against 0.5159) and play about level with
  it. They may have met some of those positions before, with the slower nets' scores.
- **Settings tuned at a fixed number of nodes did not hold on a clock.** Tune on a clock.
- **A short round is enough when adding new scores to a trained net.** The third round made it worse.
