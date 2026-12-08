#!/usr/bin/env python3
"""Gera crates/filume-ui/src/icons.rs e assets/fonts/Tabler-Subset.ttf.

Uso: python3 tools/gen_icons.py <pasta do pacote @tabler/icons-webfont 3.31.0>
A lista de ícones fica em tools/tabler-icons.txt ("CONSTANTE nome-tabler").
"""
import re, subprocess, sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
pkg = Path(sys.argv[1])
css = (pkg / "dist/tabler-icons.css").read_text()
codes = {m.group(1): int(m.group(2), 16) for m in re.finditer(r'\.ti-([a-z0-9-]+):before\s*\{\s*content:\s*"\\([0-9a-f]+)"', css)}
lines = [l.split() for l in (root / "tools/tabler-icons.txt").read_text().splitlines() if l.strip()]
out = ["//! Ícones Tabler (MIT, https://tabler.io/icons) — subconjunto usado pelo FiLume.",
       "//! Gerado por tools/gen_icons.py a partir de @tabler/icons-webfont 3.31.0 (traço 1,5).", ""]
used = []
for const, name in lines:
    cp = codes[name]
    used.append(cp)
    out += [f"/// ti-{name}", f'pub const {const}: &str = "\\u{{{cp:x}}}";']
(root / "crates/filume-ui/src/icons.rs").write_text("\n".join(out) + "\n")
uni = ",".join(f"U+{c:04x}" for c in sorted(set(used)))
subprocess.run([sys.executable, "-m", "fontTools.subset", str(pkg / "dist/fonts/tabler-icons-300.ttf"), f"--unicodes={uni}",
                f"--output-file={root / 'assets/fonts/Tabler-Subset.ttf'}", "--no-hinting", "--layout-features="], check=True)
print(len(used), "ícones")
