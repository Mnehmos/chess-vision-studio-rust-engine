# Kaizen on the net and the handcrafted evaluation, 2027-01-01

The same search with a better evaluation: the small net now sees which pieces are attacked and
defended, it was taught by two slower nets, and the handcrafted weights were fitted again with the
net on. It still learned only from this engine's own games. `--no-small-net` plays the same moves
as before. This was not a run of the loop, whose rules exclude nets.

## Result

Each match used one thread and 64 MB of hash a side, four games at a time. Ranges are 95%.

| Match | Limit | Games | W-L-D | Score | Elo |
|---|---|---:|---:|---:|---:|
| New engine against the [small-net](../small-net/README.md) engine | 1+0.02 | 1,600 | 603-285-712 | 59.9% | +70 ± 13 |
| New engine against full Stockfish 16 | 10+0.1 | 200 | 8-147-45 | 15.2% | -298 (-354 to -252) |
| Small-net engine against full Stockfish 16 | 10+0.1 | 200 | 6-162-32 | 11.0% | -363 (-432 to -311) |

**The new engine is about 70 Elo stronger against its predecessor.** Against Stockfish the gap shrank
by about 65 Elo, which agrees, but 200 games a side are too few to prove that by themselves.

- The two Stockfish matches used the same 200 openings, from 1,500 made for this test with a seed
  that was not kept. They were used nowhere in training or trials. The first match used the
  openings of development.
- **Do not compare these scores with the 18.8% in the small-net report.** The cloud machine changed
  between the two. On this processor Stockfish runs about 12% faster and this engine about 11%
  slower, which is why the older engine was played again.
- The new engine's match against Stockfish was planned for 300 games. It was cut to 200, without
  regard to its score, to make time for the older engine's.
- No game was lost on time or by an illegal move.

## What changed

- **Attacked and defended.** Each of the net's inputs is a piece on a square. It now also says whether
  the other side attacks that piece and whether its own side defends it. The net went
  from 65 to 126 million positions.
- **Eight king zones** instead of four, at no cost in speed.
- **Teachers.** Two nets with two more small layers judge better, but are about a fifth slower,
  and lose on a clock. Their mean answer was seven tenths of what the fast net learned
  from. Half of its positions were new ones, a quiet move away from a game.
- **The handcrafted weights** have a second version, fitted with the net's part of the score added
  (`src/eval/terms-net.bin`). It is used only with the net.
- **Speed.** The hash table and the net's table ask Linux for large memory pages, and the sums for a
  new position start from the nearest of the last few.

## Steps on the way

| Step | Match | Score |
|---|---|---|
| Attacked and defended inputs, 81 million positions | 1,000 games on a clock against the small-net engine | 52.3% (+16 ± 16) |
| The same taught by two slower nets | 1,600 games on a clock against the small-net engine | 55.1% (+36 ± 13) |
| Better teachers, 126 million positions, eight king zones, large pages | 1,600 games on a clock against the small-net engine | 59.9% (+70 ± 13) |

## What was learned

- **Teaching gives a fast net part of a slow net's judgment for free.** It was the largest single
  gain of the day.
- **Speed is expensive.** In self-play at 1+0.02, twice the speed is worth about 100 Elo. The net with
  two more layers won 52.8% at 5,000 nodes a move and only 45.6% of 1,000 games on a clock.
- **Rounding can ruin a net without any test failing.** A version with its small layers in bytes
  lost most of what it had learned. `netfit check` now compares the engine's own answers with the
  training loss.
- **15 more search ideas, 4,000 games in random halves:** the best was worth 5 ± 8 Elo. None was kept.
- No gain either from: dropping the oldest games, extra weight on positions with many pieces, a net without
  the handcrafted evaluation (level with the small-net engine on a clock), or skipping the net when
  the game is clearly decided.

## To continue

[fit/netfit](../../../fit/netfit/README.md) has the commands. `netfit teach` works with any nets of the
engine's present design. **The two teachers used here had two more small layers, and the code for
those is not in this repository**, because such a net loses on a clock.
