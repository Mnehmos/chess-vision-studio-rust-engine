"""Fit the evaluation weights to self-play games.

usage: fit.py OUT.blood PREFIX...   (PREFIX.fen traced to PREFIX.tr, PREFIX.y from extract.py)
Loss: squared error between sigmoid(evaluation) and a mix of game result and search score."""
import sys, numpy as np, json
sys.path.insert(0, __file__.rsplit("/", 1)[0])
import weights
N, K = 621, 0.0045
out, pre = sys.argv[1], sys.argv[2:]
X = np.concatenate([np.fromfile(p + ".tr", np.uint8).reshape(-1, N + 3) for p in pre])
Y = np.concatenate([np.loadtxt(p + ".y", dtype=np.float32) for p in pre])
assert len(X) == len(Y)
n = len(X)
print("positions", n)
target = 0.6 / (1 + np.exp(-K * Y[:, 0])) + 0.4 * Y[:, 1]
ph = X[:, 0].astype(np.float32) / 24
sc = X[:, 1:3].astype(np.float32) / 64
F = X[:, 3:].view(np.int8)
rng = np.random.default_rng(1)
perm = rng.permutation(n)
test, train = perm[: n // 20], perm[n // 20 :]
w = np.zeros((N, 2), np.float32)
for k, v in enumerate([90, 320, 340, 500, 1000, 0]): w[k * 64 : k * 64 + 64] = v
ref = w.copy()
def pred(idx, w):
    f = F[idx].astype(np.float32)
    e = f @ w
    s = np.where(e[:, 1] > 0, sc[idx, 0], sc[idx, 1])
    a, b = ph[idx], (1 - ph[idx]) * s
    return f, a, b, 1 / (1 + np.exp(-K * (e[:, 0] * a + e[:, 1] * b)))
def loss(w):
    t = 0
    for c in np.array_split(test, 20): t += ((pred(c, w)[3] - target[c]) ** 2).sum()
    return t / len(test)
m = np.zeros_like(w); v = np.zeros_like(w); t = 0
E = 16; B = 16384
print("start", loss(w))
for ep in range(E):
    rng.shuffle(train)
    lr = 2.0 * (0.5 * (1 + np.cos(np.pi * ep / E))) + 0.02
    for i in range(0, len(train), B):
        c = train[i : i + B]
        f, a, b, y = pred(c, w)
        d = (y - target[c]) * y * (1 - y) * K * 2 / len(c)
        g = np.stack([f.T @ (d * a), f.T @ (d * b)], 1) + 1e-10 * (w - ref)
        t += 1
        m = 0.9 * m + 0.1 * g; v = 0.999 * v + 0.001 * g * g
        w -= lr * (m / (1 - 0.9 ** t)) / (np.sqrt(v / (1 - 0.999 ** t)) + 1e-9)
    print(ep, "%.6f" % loss(w), flush=True)
weights.write(w[:, 0], w[:, 1], out)
names = ["P","N","B","R","Q"]
for k in range(5):
    r = w[k*64+8*(k==0):k*64+64-8*(k==0)]; print(names[k], r.mean(0).round())
print("passed", w[450:458].round().tolist()); print("danger", w[562:602,0].round().tolist()); print("rest", w[498:508].round().tolist(), w[508:528].round().tolist())
