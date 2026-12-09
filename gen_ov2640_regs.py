#!/usr/bin/env python3
# """Convert the OV2640 register tables of Arducam's PICO_SPI_CAM C driver into Rust.

# Source:  https://github.com/ArduCAM/PICO_SPI_CAM  (file C/ArduCAM/ov2640_regs.h)
# Usage:   python gen_ov2640_regs.py <path to ov2640_regs.h> <output ov2640_regs.rs> [commit-hash]

# The tables end with the terminator entry {0xff, 0xff}. It is NOT copied into the
# Rust arrays (see the note in the generated file).
# """

import re
import sys

TABLES = [
    "OV2640_JPEG_INIT",
    "OV2640_YUV422",
    "OV2640_JPEG",
    "OV2640_160x120_JPEG",
    "OV2640_176x144_JPEG",
    "OV2640_320x240_JPEG",
    "OV2640_352x288_JPEG",
    "OV2640_640x480_JPEG",
    "OV2640_800x600_JPEG",
    "OV2640_1024x768_JPEG",
    "OV2640_1280x1024_JPEG",
    "OV2640_1600x1200_JPEG",
]

ENTRY = re.compile(r"\{\s*(0[xX][0-9a-fA-F]{1,2})\s*,\s*(0[xX][0-9a-fA-F]{1,2})\s*\}")


def strip_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    return re.sub(r"//[^\n]*", "", text)


def extract(src: str, name: str):
    m = re.search(r"const\s+struct\s+sensor_reg\s+" + re.escape(name) + r"\s*\[\s*\]\s*=\s*\{", src)
    if not m:
        raise SystemExit(f"table {name} not found")
    start = m.end()
    end = src.index("};", start)
    body = strip_comments(src[start:end])
    entries = [(int(a, 16), int(b, 16)) for a, b in ENTRY.findall(body)]
    # sanity: number of '{' in the body must equal number of parsed entries
    opens = body.count("{")
    if opens != len(entries):
        raise SystemExit(f"{name}: {opens} braces but {len(entries)} parsed entries")
    if not entries or entries[-1] != (0xFF, 0xFF):
        raise SystemExit(f"{name}: terminator (0xff, 0xff) missing at the end")
    if any(e == (0xFF, 0xFF) for e in entries[:-1]):
        raise SystemExit(f"{name}: terminator found before the end")
    return entries[:-1]


def main():
    if len(sys.argv) < 3:
        raise SystemExit(__doc__)
    src = open(sys.argv[1], encoding="utf-8", errors="replace").read()
    commit = sys.argv[3] if len(sys.argv) > 3 else "unknown"
    out = []
    out.append("//! OV2640 register tables (register, value) for JPEG output.")
    out.append("//!")
    out.append("//! GENERATED FILE, do not edit by hand. Generator: gen_ov2640_regs.py")
    out.append("//! Source: https://github.com/ArduCAM/PICO_SPI_CAM, file C/ArduCAM/ov2640_regs.h")
    out.append(f"//! Commit: {commit}")
    out.append("//! The repository contains an ISC-style LICENSE file (Copyright (c) 2020 The6P4C).")
    out.append("//! The header file itself carries no license text. Cite repository and commit in the thesis.")
    out.append("//!")
    out.append("//! The C tables end with the terminator entry (0xff, 0xff). The C function wrSensorRegs8_8 writes")
    out.append("//! that terminator to the sensor, the Python version of the same repository does not.")
    out.append("//! Here the terminator is left out of the arrays.")
    out.append("")
    counts = []
    for name in TABLES:
        entries = extract(src, name)
        counts.append((name, len(entries)))
        rust_name = name.upper()
        out.append(f"pub const {rust_name}: &[(u8, u8)] = &[")
        for i in range(0, len(entries), 4):
            row = ", ".join(f"(0x{r:02x}, 0x{v:02x})" for r, v in entries[i:i + 4])
            out.append(f"    {row},")
        out.append("];")
        out.append("")
    open(sys.argv[2], "w", encoding="utf-8").write("\n".join(out))
    for name, n in counts:
        print(f"{name:28s} {n:4d} entries")


if __name__ == "__main__":
    main()