# Self-improving engine loop

A coding agent edits the engine, plays it against the current best version, and keeps the
edit only if the results say it is stronger. The target is the **no-net engine**: this
repo's engine run with no arguments, so the neural net is off and the evaluation is
handcrafted. The idea comes from
[Beating Neural Nets with Code](https://github.com/Trinkle23897/beating-neural-nets).

Since the small net in `src/eval/net.rs`, the engine run with no arguments does use a net.
The no-net engine is that one with `--no-small-net`. For a new no-net run, first commit
`small_net: false` in `src/search/types.rs` and start from that commit.

`start.json` describes the starting version and how it plays ten fixed positions. `init`
refuses to begin from an engine that plays them differently.

## Run it

Needs Rust, Python 3.11 or newer, and `pip install chess`. It works on Windows and Linux
and does not use cutechess or any fixed path.

```bash
python benchmarks/loop/loop.py init --run pilot        # once: builds, makes the openings
python benchmarks/loop/loop.py selfplay --run pilot    # any time: 120 recorded games
python benchmarks/loop/loop.py round --run pilot -m "what changed and why"
python benchmarks/loop/loop.py status --run pilot
python benchmarks/loop/loop.py final --run pilot --stockfish path/to/stockfish
```

Everything is written under `loop-runs/<run>/`, which git ignores. To hand the work to an
agent, start it in `loop-runs/<run>/work` and give it [AGENT.md](AGENT.md).

Settings are listed in `DEFAULTS` in `loop.py`. Change them at the start of a run, for
example `init --run pilot --set concurrency=12`. By default it plays one game per
processor thread, minus one. Use fewer if the equal-time test shows time forfeits.

## One round

| Step | What happens | If it fails |
|---|---|---|
| Safety checks | Allowed files only, build, rules-of-chess tests, repeatable search | Fix it and try again; no round is used |
| Quick screen | 400 games at 40,000 nodes a move | Discarded under 50% |
| Match test | Up to 4,000 games, sequential test of 0 against +10 Elo | Discarded unless it crosses the upper bound |
| Yardstick, if set | 1,200 games against full-strength Stockfish on 3,000 nodes a move | Discarded if it scores over 10 Elo below the best version |
| Equal-time test | Up to 4,000 games at 3+0.06, sequential test of -10 against 0 Elo | Discarded on the lower bound, or under 50% at the cap |

A kept change is committed on the branch `loop/<run>` and becomes the version to beat. A
discarded change is saved in `patches/` and removed from the work folder. After every fifth
kept change, the best version replays 1,000 games against the start.

The safety checks run only tests about the rules of chess. Tests that pin today's
evaluation or search choices can fail on a kept change, so update them before merging one.

## An outside yardstick

Games against the previous version overstate progress, because both sides share the same blind
spots. `init --set 'yardstick="path/to/stockfish"'` adds the yardstick step, and the final test
then also plays the best and the starting version against it. It is used only to measure:
never fit or tune anything on its games.

## Measuring the gain

`final` can run once per run, on openings no round has used. The best version plays the start
4,000 games at 40,000 nodes a move (about +/-10 Elo) and 1,000 at 10+0.1, and the flagship
with its neural net 1,000 of each.

With `--stockfish`, Stockfish limited to four strengths plays 200 games at 10+0.1 against the
best version (2400 to 3000 Elo) and against the flagship (2200 to 2800). Those games use
`--smarttime`, as in `benchmarks/ANCHOR_2026-09-11.md`. If the test is interrupted, run the same command
again: finished matches are kept and the rest are played. `--matches 3` stops after three.

## What this does not enforce

The runner blocks edits outside `src/` and `fit/`, and blocks `src/bin/` and the neural-net
code. It cannot stop an agent with access to the whole machine from reading
`loop-runs/<run>/hidden/`, which holds the test games and sealed openings, or from fitting
its tables with gradient descent. AGENT.md states those rules.
