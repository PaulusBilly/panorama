#!/usr/bin/env python3
"""Replace on-scale spacing literals with `theme::space` tokens.

`.gap(px(12.0))` becomes `.gap(space::MD)`. Only exact matches of the scale move, so at the
default 16px rem the result is pixel-identical; off-scale values (6, 10, 20, ...) stay for a
person to map per screen. Run from the repo root; prints the files it changed.
"""
import pathlib, re, sys

SCALE = {2: "XXS", 4: "XS", 8: "SM", 12: "MD", 16: "LG", 24: "XL", 32: "XXL", 48: "X3L", 64: "X4L"}
METHODS = "p|px|py|pt|pb|pl|pr|ps|pe|m|mx|my|mt|mb|ml|mr|gap|gap_x|gap_y"
CALL = re.compile(rf"\.({METHODS})\(px\((\d+)(?:\.0?)?\)\)")
SKIP = ("/theme/", "fixtures.rs")

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "crates/panorama-app/src")
for path in sorted(root.rglob("*.rs")):
    if any(s in str(path) for s in SKIP) or "test" in path.name:
        continue
    src = path.read_text()
    out = CALL.sub(lambda m: f".{m[1]}(space::{SCALE[int(m[2])]})" if int(m[2]) in SCALE else m[0], src)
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
