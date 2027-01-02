# A net that is the whole evaluation, 2027-01-01

The engine of [kaizen-net](../kaizen-net/README.md) added its net to the handcrafted evaluation.
Here the net stands alone. It has 256 units instead of 128. It judges positions slightly worse than the
two together did, but the handcrafted evaluation took about 30% of the engine's time, and without it
the engine is stronger on a clock. The net learned only from this engine's own games.
`--no-small-net` still gives the handcrafted evaluation. Its search changed only in how threats are
found when moves are sorted, as below.
This was not a run of the loop, whose rules exclude nets.

## Result

One thread and 64 MB of hash a side, four games at a time. Ranges are 95%.

| Final match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| New engine against the kaizen-net engine | 1+0.02 | 1,000 | 321-200-479 | 56.0% | +42 ± 15 |
| The same two | 10+0.1 | 400 | 107-75-218 | 54.0% | +28 ± 23 |
| New engine against full Stockfish 16 | 10+0.1 | 300 | 9-200-91 | 18.2% | -261 (-300 to -228) |
| Kaizen-net engine against full Stockfish 16 | 10+0.1 | 300 | 12-209-79 | 17.2% | -273 (-315 to -238) |

**The new engine is stronger than its predecessor: about 42 Elo in fast games, and about 28 with ten times
as long to think. Against Stockfish no gain is proven:** the scores differ by one point, far less than 300 games a side can tell apart.

- The openings came from the sealed set of kaizen-net, from a part not used before. Both
  Stockfish matches used the same ones. The matches and their lengths were fixed before the first game, except for the match at 10+0.1 between the
  two engines. It was added, with its length, during the kaizen-net engine's match against
  Stockfish, to see whether the gain holds with more time.
- The kaizen-net engine scored 15.2% of 200 games in its own report, on other openings. Compare only
  the rows of this table with each other.
- No game was lost on time or by an illegal move.

Trials on the way, on the openings of development:

| Match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| First net alone (d2) against the kaizen-net engine | 1+0.02 | 1,000 | 295-234-471 | 53.0% | +21 ± 15 |
| Trained further (d3) against d2, same code | 1+0.02 | 1,000 | 258-234-508 | 51.2% | +8 ± 15 |

## What changed

- **The net alone.** `src/eval/net.bin` is 12.6 MB. Its held-out loss was 0.50652 against 0.50616 for net
  and handcrafted evaluation together, on the same files.
- **Changed pieces are found by comparing whole boards at once**, with AVX-512 where the processor has
  it: about 5% faster, same moves.
- **Threats and checks are found once a node** when quiet moves are sorted, not once a move:
  about 5% less time a node. A line that the move itself opens is no longer seen, which changes a few
  searches. At 5,000 nodes a move the change scored 50.9% of 1,000 games. That was with
  the net; it was not played without.
- **Removed:** the second set of handcrafted weights (`src/eval/terms-net.bin`), and with it
  `evalfit --net 1` and `netfit --base 1`.

## How the net was trained

- 138 million positions from the engine's own games at 700 nodes a move. The last 10 million are games
  of the new engine itself.
- Two slower teachers, as in kaizen-net. One of them was trained for one more round.
  Half of what the net learned from was new positions, a quiet move away from a game.
- The shipped net (d3) went on from d2 for two more rounds. Its held-out loss is 0.50584, against 0.50603 for
  d2 on the same files. The match between them is too short to prove a gain by itself. It is kept
  because it agrees with the loss and costs no speed.

## Tried and dropped

- **Attacked by a cheaper piece**, as another input: no better held-out loss.
- **256 units beside the handcrafted evaluation:** a slightly better loss, 8% slower.
- **384 or 512 units alone:** at least 4% and about 19% slower.
- **Two more small layers:** better judgment, but they cost about as much speed as they would gain.
- **A build guided by a practice run (PGO):** about 1% faster, within the noise.

## Lessons

- **Loss does not count time.** A net with a worse loss won on a clock because it let the engine
  search more.
- **Check "same moves" with long searches and whole lines.** A check of the score and best move at
  20,000 nodes missed a change that showed at 300,000.
- **Give each worktree its own build folder.** With a shared one, cargo once handed back the other
  worktree's engine.
