#!/usr/bin/env python3
"""Gera core/src/base14.hpp: larguras das 14 fontes padrão do PDF (métricas AFM
da Adobe, distribuídas com o reportlab) e as codificações Standard, WinAnsi e
MacRoman, usadas pelo Tarjar para posicionar glifos sem /Widths.

Uso: python3 tools/gen_base14.py > core/src/base14.hpp
     python3 tools/gen_base14.py --rust > crates/filume-core/src/convert/base14.rs
"""
import sys
from reportlab.pdfbase import _fontdata as f

if "--rust" in sys.argv:
    print("//! Gerado por tools/gen_base14.py (--rust): larguras das fontes Helvetica do PDF")
    print("//! na codificação WinAnsi, em 1/1000 em (métricas AFM da Adobe, via reportlab).")
    print("//! Courier tem 600 em todos os glifos.\n")
    print("/// Helvetica, -Bold, -Oblique, -BoldOblique; índice = byte WinAnsi.")
    print("pub const HELVETICA: [[u16; 256]; 4] = [")
    for n in ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique"]:
        w = f.widthsByFontGlyph[n]
        print("    [" + ", ".join(str(w.get(g, 0) if g else 0) for g in f.WinAnsiEncoding) + "],")
    print("];")
    sys.exit(0)

FONTS = ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique",
         "Times-Roman", "Times-Bold", "Times-Italic", "Times-BoldItalic"]
names = sorted(set().union(*(f.widthsByFontGlyph[n].keys() for n in FONTS)))
idx = {n: i for i, n in enumerate(names)}


def enc(e):
    return [idx.get(g, 0xFFFF) if g else 0xFFFF for g in e]


def builtin(font, encoding):
    w = f.widthsByFontGlyph[font]
    return [w.get(g, 0) if g else 0 for g in encoding]


out = ["// Gerado por tools/gen_base14.py a partir das métricas AFM da Adobe (via reportlab).",
       "// Larguras em 1/1000 em; as fontes Courier têm 600 em todos os glifos.",
       "#pragma once", "#include <cstdint>", "namespace fl::base14 {", f"constexpr int kNames = {len(names)};",
       "inline const char* const kGlyphNames[kNames] = {"]
for i in range(0, len(names), 8):
    out.append("  " + ", ".join(f'"{n}"' for n in names[i:i + 8]) + ",")
out += ["};", "// 0 StandardEncoding · 1 WinAnsiEncoding · 2 MacRomanEncoding (índice em kGlyphNames; 0xFFFF = vazio)",
        "inline const uint16_t kEncodings[3][256] = {"]
for e in (f.StandardEncoding, f.WinAnsiEncoding, f.MacRomanEncoding):
    out.append("  {" + ",".join(map(str, enc(e))) + "},")
out += ["};", "// " + ", ".join(["Helvetica", "-Bold", "-Oblique", "-BoldOblique", "Times-Roman", "-Bold", "-Italic", "-BoldItalic"])
        + " (0 = sem o glifo)", "inline const uint16_t kWidths[8][kNames] = {"]
for n in FONTS:
    w = f.widthsByFontGlyph[n]
    out.append("  {" + ",".join(str(w.get(g, 0)) for g in names) + "},")
out += ["};",
        "inline const uint16_t kSymbol[256] = {" + ",".join(map(str, builtin("Symbol", f.SymbolEncoding))) + "};",
        "inline const uint16_t kZapf[256] = {" + ",".join(map(str, builtin("ZapfDingbats", f.ZapfDingbatsEncoding))) + "};",
        "}  // namespace fl::base14"]
print("\n".join(out))
