#!/usr/bin/env python3
"""Replace on-scale spacing literals with `theme::space` tokens.

`.gap(px(12.0))` becomes `.gap(space::MD)`. Only exact matches of the scale move, so at the
default 16px rem the result is pixel-identical; off-scale values (6, 10, 20, ...) stay.

With `--snap`, off-scale values in SNAP move to the step chosen for them too. That changes the
look, so check the captures afterwards. Ties go to the tighter step, except where the larger one
keeps a group from collapsing (3 -> XS). Run from the repo root; prints the files it changed.
"""
import pathlib, re, sys

SCALE = {2: "XXS", 4: "XS", 8: "SM", 12: "MD", 16: "LG", 24: "XL", 32: "XXL", 48: "X3L", 64: "X4L"}
# Off-scale literal -> the step it snaps to with --snap.
SNAP = {3: "XS", 5: "XS", 6: "SM", 9: "SM", 10: "SM", 14: "MD", 18: "LG", 20: "LG", 22: "XL",
        26: "XL", 28: "XL"}
METHODS = "p|px|py|pt|pb|pl|pr|ps|pe|m|mx|my|mt|mb|ml|mr|gap|gap_x|gap_y"
CALL = re.compile(rf"\.({METHODS})\(px\((\d+)(?:\.0?)?\)\)")
SKIP = ("/theme/", "/ui/", "fixtures.rs")

args = [a for a in sys.argv[1:] if a != "--snap"]
steps = {**SCALE, **SNAP} if "--snap" in sys.argv else SCALE
root = pathlib.Path(args[0] if args else "crates/panorama-app/src")
for path in sorted(root.rglob("*.rs")):
    if any(s in str(path) for s in SKIP) or "test" in path.name:
        continue
    src = path.read_text()
    out = CALL.sub(lambda m: f".{m[1]}(space::{steps[int(m[2])]})" if int(m[2]) in steps else m[0], src)
    if out == src:
        continue
    if not re.search(r"^use crate::theme::space;|theme::\{[^}]*\bspace\b", out, re.M):
        # Insert before the first top-level `use`, after any module docs; rustfmt sorts it.
        lines = out.split("\n")
        at = next(i for i, l in enumerate(lines) if l.startswith("use ") or l.startswith("pub use "))
        lines.insert(at, "use crate::theme::space;")
        out = "\n".join(lines)
    path.write_text(out)
    print(path)
