"""Replace the scores in self-play records by Stockfish's, for `netfit`.

    python3 stockfish_scores.py STOCKFISH NODES IN.jsonl OUT.jsonl

Each position is searched for NODES nodes on one thread. Run one process a core, each with its own
files. Positions with a mate score are left out. Stockfish's centipawns are multiplied by 0.9,
because its scores are spread a little wider than this engine's for the same results.
"""
import re
import subprocess
import sys
import threading

SCALE = 0.9
LIMIT = 2900


def records(path):
    with open(path) as file:
        for line in file:
            if '"quiet":true' in line:
                start = line.index('"fen":"') + 7
                yield line, line[start:line.index('"', start)]


def main():
    engine, nodes, source, target = sys.argv[1:5]
    child = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    answered = threading.Event()

    def feed():
        child.stdin.write("setoption name Hash value 16\n")
        for _, fen in records(source):
            child.stdin.write(f"position fen {fen}\ngo nodes {nodes}\n")
        child.stdin.flush()
        # `quit` would cut a running search short.
        answered.wait()
        child.stdin.write("quit\n")
        child.stdin.close()

    left = sum(1 for _ in records(source))
    if left == 0:
        sys.exit(f"no quiet positions in {source}")
    threading.Thread(target=feed).start()
    score = None
    with open(target, "w") as out:
        todo = records(source)
        for line in child.stdout:
            if " score " in line:
                words = line.split()
                at = words.index("score")
                score = int(words[at + 2]) if words[at + 1] == "cp" else None
            elif line.startswith("bestmove"):
                record, fen = next(todo)
                if score is not None:
                    white = score if fen.split()[1] == "w" else -score
                    white = round(white * SCALE)
                    if abs(white) <= LIMIT:
                        out.write(re.sub(r'"cp":-?\d+', f'"cp":{white}', record, count=1))
                score = None
                left -= 1
                if left == 0:
                    answered.set()
    child.wait()


if __name__ == "__main__":
    main()
