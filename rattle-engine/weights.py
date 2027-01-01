"""Writes engine/src/weights.rs from the Rust engine's weight files, since Rattle has no include_bytes!."""
import pathlib
import struct

here = pathlib.Path(__file__).resolve().parent
out = ['''//! Weights fitted to the Rust engine's own games. `weights.py` copies them from its `terms.bin`,
//! `terms-net.bin` and `quiet_prior.bin`. A term has a middlegame and an endgame weight.
''']
for name, file in (("PLAIN", "eval/terms.bin"), ("WITH_NET", "eval/terms-net.bin"), ("PRIOR", "search/quiet_prior.bin")):
    raw = (here.parent / "src" / file).read_bytes()
    numbers = struct.unpack(f"<{len(raw) // 2}h", raw)
    out.append(f"pub static {name}: [i16; {len(numbers)}] = [")
    out += ["    " + " ".join(f"{n}," for n in numbers[i:i + 20]) for i in range(0, len(numbers), 20)]
    out.append("];\n")
(here / "engine/src/weights.rs").write_text("\n".join(out))
