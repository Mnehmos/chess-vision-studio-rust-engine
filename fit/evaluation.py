#!/usr/bin/env python3
"""Solve for the evaluation weights in src/eval/learned_eval.bin.

  cargo run --release --manifest-path fit/evalfit/Cargo.toml -- rows.bin RECORDS.jsonl...
  python fit/evaluation.py rows.bin --out src/eval/learned_eval.bin

The target for each quiet position mixes the search score with the game result. The weights
are the exact ridge-regression solution of one linear system, so nothing is trained by
gradient descent. Shrinking towards zero means shrinking towards the handcrafted evaluation.
"""
import argparse

import numpy as np

TERMS = 663
UNIT = 16  # stored weights are 1/16 centipawn


def read(path):
    raw = open(path, "rb").read()
    u16 = np.frombuffer(raw, "<u2")
    i16 = np.frombuffer(raw, "<i2")
    heads, at = [], 0
    while at < len(u16):
        heads.append(at)
        at += 4 + 2 * int(u16[at + 3])
    h = np.array(heads)
    n = u16[h + 3].astype(int)
    row = np.repeat(np.arange(len(h)), n)
    first = np.concatenate([[0], np.cumsum(n)[:-1]])
    pair = np.repeat(h + 4, n) + 2 * (np.arange(n.sum()) - np.repeat(first, n))
    return (i16[h].astype(float), i16[h + 1].astype(float), (u16[h + 2] & 255) / 2.0,
            (u16[h + 2] >> 8) / 24.0, row, u16[pair].astype(int), i16[pair + 1].astype(float))


def normal_equations(d, use, spread):
    """X'X, and X'y for the search-score and game-result parts of the target."""
    base, cp, res, mg, row, term, val = d
    parts = np.stack([cp - base, spread * (res - 0.5) - base], 1)
    a = np.zeros((2 * TERMS, 2 * TERMS))
    b = np.zeros((2 * TERMS, 2))
    rows = np.flatnonzero(use)
    for part in np.array_split(rows, max(1, len(rows) // 20000)):
        lo, hi = part[0], part[-1] + 1
        s = slice(*np.searchsorted(row, [lo, hi]))
        x = np.zeros((hi - lo, 2 * TERMS), dtype=np.float32)
        x[row[s] - lo, term[s]] = val[s] * mg[row[s]]
        x[row[s] - lo, term[s] + TERMS] = val[s] * (1 - mg[row[s]])
        x[~use[lo:hi]] = 0
        a += x.T @ x
        b += x.T @ parts[lo:hi]
    return a, b


def solve(equations, mix, ridge):
    a, b = equations
    return np.linalg.solve(a + ridge * np.eye(len(a)), b @ [1 - mix, mix])


def predict(d, w):
    base, _, _, mg, row, term, val = d
    part = val * (w[term] * mg[row] + w[term + TERMS] * (1 - mg[row]))
    return base + np.bincount(row, weights=part, minlength=len(base))


def loss(score, res):
    """Best log loss over the scale of the score-to-result curve."""
    best = 9.0
    for k in np.linspace(60, 500, 45):
        p = np.clip(1 / (1 + np.exp(-score / k)), 1e-6, 1 - 1e-6)
        best = min(best, -(res * np.log(p) + (1 - res) * np.log(1 - p)).mean())
    return best


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("rows")
    ap.add_argument("--out", required=True)
    ap.add_argument("--mix", type=float, nargs="+", default=[0.3])
    ap.add_argument("--spread", type=float, default=800.0)
    ap.add_argument("--ridge", type=float, nargs="+", default=[100.0])
    args = ap.parse_args()
    d = read(args.rows)
    count = len(d[0])
    held = np.arange(count) >= count * 0.9  # rows follow game order, so these games are unseen
    print(f"{count} rows; held-out loss: search {loss(d[1][held], d[2][held]):.4f}, "
          f"handcrafted {loss(d[0][held], d[2][held]):.4f}")
    train, rest = (normal_equations(d, u, args.spread) for u in (~held, held))
    best = (9.0,)
    for mix in args.mix:
        for ridge in args.ridge:
            w = solve(train, mix, ridge)
            p = predict(d, w)[held]
            score = loss(p, d[2][held])
            print(f"mix {mix} ridge {ridge}: loss {score:.4f}, "
                  f"distance to search {np.abs(p - d[1][held]).mean():.1f} "
                  f"(handcrafted {np.abs(d[0][held] - d[1][held]).mean():.1f})", flush=True)
            best = min(best, (score, mix, ridge))
    w = solve([x + y for x, y in zip(train, rest)], best[1], best[2])
    np.clip(np.round(w.reshape(2, TERMS).T * UNIT), -32000, 32000).astype("<i2").tofile(args.out)
    print("wrote", args.out, "with mix", best[1], "ridge", best[2])


if __name__ == "__main__":
    main()
