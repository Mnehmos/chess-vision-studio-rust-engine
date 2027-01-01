# The small net, 2026-12-31

The no-net search (`src/search/nonet.rs`) now adds a small neural net to its handcrafted
evaluation. The net has 128 units (`src/eval/net.rs`), and it learned only from this engine's own
games. `--no-small-net` gives the no-net engine of [kaizen-2](../kaizen-2/README.md) unchanged.
This was not a run of the loop, whose rules exclude nets.

## Final test

2,000 new openings, made for this test with a seed that was not kept, and used nowhere in
training or in the trials. The engine and the list of matches were fixed before the first game.
Ranges are 95%.

| Match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| With the net against without | 20,000 nodes | 1,000 | 635-111-254 | 76.2% | +202 ± 21 |
| With the net against without | 10+0.1 | 400 | 212-39-149 | 71.6% | +161 ± 28 |
| With the net against full Stockfish 16 on 3,000 nodes | 20,000 nodes | 1,200 | 735-190-275 | 72.7% | +170 ± 19 |
| With the net against Stockfish 16 at 3190 | 10+0.1 | 400 | 215-71-114 | 68.0% | +131 ± 30 |
| Without the net against Stockfish 16 at 3190 | 10+0.1 | 200 | 78-64-58 | 53.5% | +24 ± 41 |
| With the net against the flagship and its nets | 40,000 nodes | 100 | 100-0-0 | 100% | too lopsided to say |
| With the net against full Stockfish 16 | 10+0.1 | 200 | 15-131-54 | 21.0% | -230 ± 46 |

**The net is worth about 160 Elo on a clock, and the gain also shows against Stockfish.** On the scale
of the earlier runs, limited-strength Stockfish at 10+0.1, the engine is at about 3320. No game was
lost on time or by an illegal move.

Notes on these numbers:

- Without the net, the engine scored 52.2% against the same 3,000-node Stockfish in the kaizen-2 final
  test, on other openings. It was not repeated here.
- 3190 is the highest limited strength Stockfish offers, so 3320 is read off past the end of that
  scale. It is not a rating from any public list.
- Earlier runs measured the engine without the net at 44 to 46% against Stockfish 3190. Here it scored
  53.5% of only 200 games. Chance, other openings and a different cloud machine could all play a
  part, so compare the two 3190 rows with each other, not with the older results.
- **The Stockfish 16 in this table was Ubuntu's package, which is built for SSE2 only.** On this machine
  it searches about 30% slower than a build for the processor, so the clock results against it
  flatter the engine. It also used its default 16 MB hash against the engine's 64 MB. See below.
- Four games ran at once on a 4-thread cloud machine.

## Against Stockfish built for the machine

Played afterwards with the same engine, on sealed openings that the matches above did not use.
Both Stockfish versions were built from source for this processor, with one thread and 64 MB of
hash, the same as the engine.

| Opponent | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| Full Stockfish 16 | 10+0.1 | 300 | 15-202-83 | 18.8% | -254 ± 38 |
| Full Stockfish 17 | 10+0.1 | 200 | 7-149-44 | 14.5% | -308 ± 52 |

These are the numbers to compare later versions with.

In 90 of the first 100 losses to Stockfish 16, the engine was already 1.5 pawns behind (by
Stockfish's judgment at 60,000 nodes) with 18 or more pieces on the board. Only 14 of them got there through one
mistake of more than a pawn.

## How it was trained

Each net played games against itself at 1,500 nodes a move, and the next net learned from all
the games so far.

| Positions | Taught by | Held-out loss, against the net before on the same games | Match against the net before |
|---:|---|---|---|
| 7 million | no-net engine | | 58.1% of 1,000 against the no-net engine (+57) |
| 23 million | first net | | 64.4% of 400 (+103) |
| 34 million | second | 0.51207, was 0.51358 | 54.1% of 600 (+28) |
| 48 million | third | 0.51188, was 0.51259 | 54.6% of 1,000 (+32) |
| 65 million | fourth | 0.51112, was 0.51158 | 53.5% of 1,000 (+24) |

These matches ran at a fixed number of nodes on openings used throughout development, and
overstate the gain on a clock.

## What was learned

- **More games were worth the most.** Every larger set gave a stronger net, and the last step
  still gained, so another set should help again.
- **Correcting the handcrafted evaluation beats replacing it**, at this amount of data. A net of 256
  units that replaces it scored 48.1% against the first net when trained on 23 million positions; one
  that corrects it, with half the units, scored 64.4%.
- **Order of learning matters.** Learning the search's scores first and phasing in the results of
  the games predicted unseen results better than fixed mixes with the same or higher overall loss.
- **A larger net is not better yet.** 256 units scored 49.7% of 800 games against 128 at 1+0.02.
- **The search settings already fit.** 20 changes tried in random halves over 8,658 games were
  worth 5 Elo at most each, and the best together scored 49.5% of 1,000 games on a clock.
- **Editing weights by hand only hurt.** Changing every weight at random by 10% cost about 50 Elo.
  Removing the direction that says who is winning lost 199 of 200 games.

To repeat or continue the training, see [fit/netfit](../../../fit/netfit/README.md).
