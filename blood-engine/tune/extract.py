"""Pick quiet positions from gzipped self-play records: FENs to one file, targets to another."""
import gzip, json, sys, random
out, files = sys.argv[1], sys.argv[2:]
random.seed(len(files[0]) + hash(out) % 1000)
with open(out + ".fen", "w") as f, open(out + ".y", "w") as g:
    for name in files:
        for line in gzip.open(name, "rt"):
            if random.random() > 0.5: continue
            d = json.loads(line)
            if not d["quiet"] or abs(d["cp"]) > 2000: continue
            f.write(d["fen"] + "\n"); g.write("%d %g\n" % (d["cp"], d["res"]))
