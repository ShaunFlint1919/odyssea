#!/usr/bin/env python3
"""Regenerates the binary fixtures (PNG headers and patch test files).

Deterministic: uses a fixed-seed LCG, so re-running produces identical bytes.
Run from the build/ directory: python3 scripts/gen-binary-fixtures.py
"""
import os
import struct
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures")


def png(w, h):
    """A minimal valid 1x-color PNG (signature, IHDR, empty IDAT, IEND)."""
    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(b"")) + chunk(b"IEND", b"")


def write(rel, data):
    path = os.path.join(ROOT, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)


def lcg_bytes(n, seed):
    out = bytearray()
    x = seed
    for _ in range(n):
        x = (x * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        out.append((x >> 33) & 0xFF)
    return bytes(out)


for size in (256, 64):
    write(f"cert/icons/icon_{size}.png", png(size, size))
write("store/icons/store_256.png", png(256, 256))
write("store/icons/store_64.png", png(64, 64))
write("store/icons/ach_64.png", png(64, 64))
write("store/icons/ach_32.png", png(32, 32))
write("store/icons/not_a_png.png", b"GIF89a-this-is-not-a-png-file")

# A fake asset pack: semi-structured (records + noise) so it compresses a bit.
records = b"".join(b"ASSET%05d|" % i + lcg_bytes(40, i) for i in range(1200))
old = records
new = bytearray(old)
new[10_000:10_000] = b"NEW-ASSET-BLOCK|" + lcg_bytes(300, 99)   # insertion
new[30_000:30_500] = lcg_bytes(500, 7)                          # in-place change
del new[45_000:46_000]                                          # deletion
new += lcg_bytes(2_000, 1234)                                   # appended DLC data
wrong = bytearray(old)
wrong[123] ^= 0xFF
write("patch/old.pak", old)
write("patch/new.pak", bytes(new))
write("patch/wrong_old.pak", bytes(wrong))
