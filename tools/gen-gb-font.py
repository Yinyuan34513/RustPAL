#!/usr/bin/env python3
"""Generate a Rust source file with the GB2312 bitmap font from SDLPAL's fontglyph_cn.h.

Usage: python3 tools/gen-gb-font.py <path-to-fontglyph_cn.h> <output.rs>

The header contains `static const struct { unsigned short code; unsigned char data[32]; } fontglyph_cn[] = { ... };`
Each entry is `{ 0xCODE, { 0xNN, ... 32 bytes ... } }`. Bytes are a 16x16 bitmap:
each row is 2 bytes (big-endian, MSB = leftmost pixel), rows stored top-to-bottom.
SDLPAL renders 16x16 glyphs; Rust-PAL's FontGlyph is 16x15 (15 rows x 2 bytes),
so the last row is dropped to match the existing renderer geometry.
"""
import re
import sys

def main():
    if len(sys.argv) != 3:
        print(__doc__)
        sys.exit(2)
    src_path, out_path = sys.argv[1], sys.argv[2]
    with open(src_path, encoding="utf-8", errors="replace") as f:
        text = f.read()

    # Match each glyph entry: { 0xCODE, { b0, b1, ... b31 } }
    entry_re = re.compile(r"\{\s*(0x[0-9a-fA-F]+)\s*,\s*\{([^}]*)\}\s*\}")
    glyphs = {}
    for m in entry_re.finditer(text):
        code = int(m.group(1), 16)
        bytes_ = [int(b, 16) for b in re.findall(r"0x([0-9a-fA-F]{2})", m.group(2))]
        if len(bytes_) != 32:
            print(f"warning: code 0x{code:04x} has {len(bytes_)} bytes, skipped", file=sys.stderr)
            continue
        glyphs[code] = bytes_

    if not glyphs:
        print("error: no glyphs parsed", file=sys.stderr)
        sys.exit(1)

    codes = sorted(glyphs)
    lines = []
    lines.append("//! Generated GB2312 bitmap font (16x16, derived from SDLPAL `fontglyph_cn.h`).")
    lines.append("//!")
    lines.append("//! Source: SDLPAL (GPL v3). Each glyph is 32 bytes: 16 rows of 2 big-endian")
    lines.append("//! bytes, MSB-first. Rust-PAL renders 16x15, so the trailing row is dropped")
    lines.append("//! at parse time to match `FontGlyph::rows`.")
    lines.append("//!")
    lines.append("//! Regenerate with: python3 tools/gen-gb-font.py <fontglyph_cn.h> <this file>")
    lines.append("")
    lines.append("/// Raw 16x16 glyph bytes (32 per glyph), indexed by position in `GB_FONT_GLYPHS`.")
    lines.append("pub const GB_FONT_GLYPHS: &[u8; {}] = &[".format(len(codes) * 32))
    for i, code in enumerate(codes):
        rows = []
        for r in range(16):
            rows.append(", ".join(f"0x{b:02x}" for b in glyphs[code][r*2:r*2+2]))
        lines.append(f"    // U+{code:04X}")
        lines.append("    " + ", ".join(rows) + ",")
    lines.append("];")
    lines.append("")
    lines.append("/// Unicode code points in the same order as `GB_FONT_GLYPHS`.")
    lines.append("pub const GB_FONT_CODES: &[u16; {}] = &[".format(len(codes)))
    for i in range(0, len(codes), 16):
        chunk = codes[i:i+16]
        lines.append("    " + ", ".join(f"0x{c:04x}" for c in chunk) + ",")
    lines.append("];")
    lines.append("")
    lines.append(f"/// Total glyph count: {len(codes)}.")
    lines.append(f"pub const GB_FONT_GLYPH_COUNT: usize = {len(codes)};")
    lines.append("")

    with open(out_path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines))
    print(f"wrote {out_path}: {len(codes)} glyphs, {len(codes)*32} glyph bytes")

if __name__ == "__main__":
    main()
