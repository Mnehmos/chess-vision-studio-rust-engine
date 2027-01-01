#!/usr/bin/env python3
"""match.py A B GAMES BASE INC OPENINGS [JOBS] [B's options as Name=Value...]: plays A against B, twice from each opening."""
import chess, chess.engine, sys, math, time
from concurrent.futures import ThreadPoolExecutor
a, b, games, base, inc, book, jobs, *opts = sys.argv[1:]
games, base, inc, jobs = int(games), float(base), float(inc), int(jobs)
fens = [l.strip() for l in open(book)][: games // 2]
opts = dict(o.split("=") for o in opts)
def play(i):
    board = chess.Board(fens[i // 2]); es = []; note = ""
    for path, o in ((a, {"Hash": 16}), (b, {"Hash": 16, **opts})):
        e = chess.engine.SimpleEngine.popen_uci(path, timeout=20); e.configure(o); es.append(e)
    clock = [base, base]; first = i % 2
    try:
        while not board.is_game_over(claim_draw=True) and board.fullmove_number < 250:
            side = 0 if board.turn else 1; who = side ^ first
            lim = chess.engine.Limit(white_clock=clock[0], black_clock=clock[1], white_inc=inc, black_inc=inc)
            t = time.time()
            try: r = es[who].play(board, lim, game=i)
            except chess.engine.EngineError as x: return (0 if who == 0 else 1), f"error by {'AB'[who]}: {x}"
            clock[side] += inc - (time.time() - t)
            if clock[side] < -0.05: return (0 if who == 0 else 1), f"time loss by {'AB'[who]}"
            clock[side] = max(clock[side], 0.01)
            board.push(r.move)
        res = board.result(claim_draw=True); w = {"1-0": 1, "0-1": 0}.get(res, 0.5)
        return (w if first == 0 else 1 - w), note
    finally:
        for e in es:
            try: e.quit()
            except Exception: e.close()
tot = []; notes = []
with ThreadPoolExecutor(jobs) as ex:
    for s, n in ex.map(play, range(games)):
        tot.append(s); n and notes.append(n)
m = sum(tot) / len(tot); sd = math.sqrt(sum((x - m) ** 2 for x in tot) / len(tot) / len(tot))
elo = lambda p: -400 * math.log10(1 / min(max(p, .001), .999) - 1)
print(f"{len(tot)} games: +{tot.count(1)} ={tot.count(.5)} -{tot.count(0)}  {100*m:.1f}%  Elo {elo(m):+.0f} ({elo(m-1.96*sd):+.0f} to {elo(m+1.96*sd):+.0f})", *notes[:5])
