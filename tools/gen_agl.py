#!/usr/bin/env python3
"""Gera core/src/agl.hpp: nomes de glifos da Adobe Glyph List -> Unicode
(fontTools.agl, licença BSD-3 da Adobe). Usado pelo editor de PDF para saber
qual caractere cada código de uma fonte simples representa."""
from fontTools.agl import AGL2UV
import os
out = os.path.join(os.path.dirname(__file__), "..", "core", "src", "agl.hpp")
items = sorted(AGL2UV.items())
with open(out, "w") as f:
    f.write("// Gerado por tools/gen_agl.py (Adobe Glyph List, via fontTools; licença BSD-3).\n")
    f.write("#pragma once\n#include <cstdint>\nnamespace fl::agl {\n")
    f.write("struct Entry { const char* name; uint32_t uv; };\n")
    f.write(f"constexpr int kCount = {len(items)};\n")
    f.write("inline const Entry kList[kCount] = {\n")
    for i in range(0, len(items), 6):
        f.write("  " + " ".join('{"%s", 0x%04X},' % (n, u) for n, u in items[i:i+6]) + "\n")
    f.write("};\n}  // namespace fl::agl\n")
print(len(items), "nomes")
