#!/usr/bin/env python3
"""Learn quiet-move ordering tables from self-play records.

  python fit/ordering.py extract RECORDS.jsonl... --out feats.npz
  python fit/ordering.py fit feats.npz --out src/search/quiet_prior.bin

Every quiet move is a team of four features (see `features`, which quiet_prior.rs mirrors).
Each feature gets a rating by minorization-maximization on "the search chose this move out of
these quiet moves": the generalized Bradley-Terry count update, with no gradient step.
"""
import argparse
import json
import multiprocessing as mp

import chess
import numpy as np

PIECES = 6
FROM, TO, SAFETY, THREAT = 0, 768, 1536, 1632
COUNT = 1632 + 48
SCALE = 1024  # units per natural-log unit in the stored table
VALUE = [1, 3, 3, 5, 9, 100]


def rel(sq, white):
    return sq if white else sq ^ 56


def attack_maps(b, side):
    """Squares attacked by `side`'s pawns, minors, rooks, and anything."""
    pawn = minor = rook = every = 0
    for sq in chess.scan_forward(b.occupied_co[side]):
        a = b.attacks_mask(sq)
        t = b.piece_type_at(sq)
        every |= a
        if t == 1:
            pawn |= a
        elif t in (2, 3):
            minor |= a
        elif t == 4:
            rook |= a
    return pawn, minor, rook, every


def features(b, moves):
    us, them = b.turn, not b.turn
    pawn, minor, rook, every = attack_maps(b, them)
    lesser = [0, pawn, pawn, pawn | minor, pawn | minor | rook, 0]
    own_pawn = attack_maps(b, us)[0]
    units = sum(w * chess.popcount(m) for w, m in
                ((1, b.knights | b.bishops), (2, b.rooks), (4, b.queens)))
    phase = 0 if units >= 12 else 1
    enemy = b.occupied_co[them]
    king = b.kings & enemy
    pawns, minors, rooks, queens = (enemy & m for m in
                                    (b.pawns, b.knights | b.bishops, b.rooks, b.queens))
    higher = [minors | rooks | queens, rooks | queens, rooks | queens, queens, 0, 0]
    out = []
    for m in moves:
        p = b.piece_type_at(m.from_square) - 1
        f, t = m.from_square, m.to_square
        fb, tb = 1 << f, 1 << t
        occ = (b.occupied ^ fb) | tb
        if p == 0:
            att = chess.BB_PAWN_ATTACKS[us][t]
        elif p == 1:
            att = chess.BB_KNIGHT_ATTACKS[t]
        elif p == 5:
            att = 0
        else:
            att = 0
            if p in (2, 4):
                att |= chess.BB_DIAG_ATTACKS[t][chess.BB_DIAG_MASKS[t] & occ]
            if p in (3, 4):
                att |= chess.BB_FILE_ATTACKS[t][chess.BB_FILE_MASKS[t] & occ]
                att |= chess.BB_RANK_ATTACKS[t][chess.BB_RANK_MASKS[t] & occ]
        base = (phase * 6 + p) * 64
        safety = (bool(lesser[p] & fb) | bool(lesser[p] & tb) << 1
                  | bool(every & tb) << 2 | bool(own_pawn & tb) << 3)
        threat = bool(att & higher[p]) | bool(att & king) << 1 | bool(every & tb) << 2
        out.append((FROM + base + rel(f, us), TO + base + rel(t, us),
                    SAFETY + p * 16 + safety, THREAT + p * 8 + threat))
    return out


def one(line):
    r = json.loads(line)
    if not r["quiet"]:
        return None
    b = chess.Board(r["fen"])
    moves = [m for m in b.legal_moves if not b.is_capture(m) and not m.promotion]
    ucis = [m.uci() for m in moves]
    if len(moves) < 2 or r["best"] not in ucis:
        return None
    return np.array(features(b, moves), dtype=np.int16), ucis.index(r["best"])


def extract(args):
    lines = [x for p in args.records for x in open(p, encoding="utf-8")]
    with mp.Pool() as pool:
        rows = [r for r in pool.imap(one, lines, chunksize=500) if r]
    sizes = np.array([len(f) for f, _ in rows])
    np.savez(args.out, feats=np.concatenate([f for f, _ in rows]), sizes=sizes,
             best=np.array([c for _, c in rows]))
    print(f"{len(rows)} quiet choices from {len(lines)} positions")


def evaluate(theta, feats, starts, sizes, best):
    s = theta[feats].sum(1)
    chosen = np.repeat(s[starts + best], sizes)
    rank = 1 + np.add.reduceat((s > chosen).astype(int), starts)
    top = np.maximum.reduceat(s, starts)
    ll = s[starts + best] - top - np.log(np.add.reduceat(
        np.exp(s - np.repeat(top, sizes)), starts))
    return ll.mean(), rank.mean(), (rank == 1).mean(), (rank <= 5).mean()


def fit(args):
    d = np.load(args.data)
    feats, sizes, best = d["feats"].astype(np.int64), d["sizes"], d["best"]
    cut = int(len(sizes) * 0.9)  # games are in order, so the tail is unseen games
    starts = np.concatenate([[0], np.cumsum(sizes)[:-1]])
    train = starts[cut]
    f, st, sz, be = feats[:train], starts[:cut], sizes[:cut], best[:cut]
    held = feats[train:], starts[cut:] - train, sizes[cut:], best[cut:]
    wins = np.bincount(f[st + be].ravel(), minlength=COUNT) + args.prior
    theta = np.zeros(COUNT)
    print("held out before:", evaluate(theta, *held))
    for step in range(args.steps):
        for lo, hi in ((FROM, TO), (TO, SAFETY), (SAFETY, THREAT), (THREAT, COUNT)):
            g = np.exp(theta[f].sum(1))
            share = g / np.repeat(np.add.reduceat(g, st), sz)
            col = (FROM, TO, SAFETY, THREAT).index(lo)
            want = np.bincount(f[:, col], weights=share, minlength=COUNT)[lo:hi]
            theta[lo:hi] += np.log(wins[lo:hi] / (want + args.prior))
        if step % 10 == 9:
            print(step + 1, evaluate(theta, *held), flush=True)
    np.clip(np.round(theta * SCALE), -32000, 32000).astype("<i2").tofile(args.out)


ap = argparse.ArgumentParser()
sub = ap.add_subparsers(required=True)
p = sub.add_parser("extract")
p.add_argument("records", nargs="+")
p.add_argument("--out", required=True)
p.set_defaults(func=extract)
p = sub.add_parser("fit")
p.add_argument("data")
p.add_argument("--out", required=True)
p.add_argument("--steps", type=int, default=30)
p.add_argument("--prior", type=float, default=10.0)
p.set_defaults(func=fit)
if __name__ == "__main__":
    a = ap.parse_args()
    a.func(a)
