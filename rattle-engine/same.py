#!/usr/bin/env python3
"""same.py A B GO [POSITIONS] [B's options as Name=Value...]: do two engines give the same move, score, line and node count?

same.py bazel-bin/engine/diamondback ../target/release/uci 'depth 14' 60
"""
import pathlib
import re
import subprocess
import sys

a, b, go, *rest = sys.argv[1:]
count = int(rest[0]) if rest else 60
fens = (pathlib.Path(__file__).resolve().parent / "openings.txt").read_text().splitlines()[:count]


def answers(path, options):
    engine = subprocess.Popen([path], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    for option in ["Hash=64", *options]:
        engine.stdin.write("setoption name {} value {}\n".format(*option.split("=")))
    out = []
    for fen in fens:
        engine.stdin.write(f"position fen {fen}\ngo {go}\n")
        last = ""
        for line in engine.stdout:
            if line.startswith("info depth"):
                last = line
            if line.startswith("bestmove"):
                found = re.search(r"depth (\d+) score (\w+ -?\d+) nodes (\d+).* pv (.*)", last)
                out.append((line.split()[1], found and found.groups()))
                break
    engine.stdin.write("quit\n")
    engine.stdin.flush()
    return out


pairs = list(zip(answers(a, []), answers(b, rest[1:])))
differ = [(fen, x, y) for fen, (x, y) in zip(fens, pairs) if x != y]
print(len(pairs), "positions,", len(differ), "differ")
for case in differ[:5]:
    print(*case, sep="\n  ")
sys.exit(bool(differ))
