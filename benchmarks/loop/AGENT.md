# Task for the agent

Make this chess engine stronger. You are in the work folder of one run. Edit the engine
here, then test one change at a time:

```bash
python <repo>/benchmarks/loop/loop.py round --run <run> -m "what changed and why"
```

The runner keeps the change or removes it, and tells you the totals. Rounds are limited, so
run `status` first and read what has already been tried.

## Rules

- Change only files under `src/`, except `src/bin/` and `src/eval/nnue.rs`. Scripts that fit
  tables go in `fit/`.
- One idea per round.
- No neural nets and no gradient descent. Counting, tables and decision trees are fine.
- Learn only from this engine's own games. Do not use Stockfish, the nets in `nets/`, or
  the labelled data in `training/`.
- Do not open `../hidden/`. It holds the test games and the sealed openings.
- Tables must be compiled into the engine, for example with `include_bytes!` on a file under
  `src/`. The engine is always run with no arguments.
- The same fixed-node search must always give the same answer.

## Self-play records

```bash
python <repo>/benchmarks/loop/loop.py selfplay --run <run>
```

This writes 120 games of the current best version to `../records/`, one position per line:

| Field | Meaning |
|---|---|
| `fen` | The position |
| `cp` | Search score in centipawns, from White's side |
| `res` | Game result for White: 1, 0.5 or 0 |
| `best` | The move the search chose, which was played |
| `quiet` | True if `best` is neither a capture nor a promotion |
| `rank` | Where the engine's own ordering had put `best` before that search, 1 is first |
| `legal` | Number of legal moves |

## Where to start

Move ordering is the first target. In `src/search/ordering.rs`, quiet moves are ordered by
history that is rebuilt from nothing on every search. Learn from the records which quiet
moves deep searches end up choosing, store that as tables keyed on local features such as
piece, destination, pawn structure and nearby attackers, and add it to the quiet score.

After that, consider the evaluation in `src/eval/`, then the pruning margins in
`src/search/types.rs`. `docs/SEARCH_SWITCHES.md` lists what was tried with the neural net
on; pruning that failed there may behave differently here.

The match test reliably finds gains of 20 Elo or more and usually misses gains under 10, so
prefer larger ideas to small tuning.
