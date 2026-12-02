#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
#
# Stage the Chinese pinyin table for the fono-voice mirror.
#
# The local engine's Chinese voice was trained on pinyin initials, finals and
# tone digits, not IPA. This script turns the MIT-licensed pypinyin data into a
# compact table (characters, their default reading, and the polyphone phrases
# whose reading differs from those defaults) in the format
# `crates/fono-tts/src/pinyin.rs` parses.
#
# The table is engine-independent: it stores TONE3 syllables and tones, so a
# future Kokoro Chinese encoder can share it.
#
# Upload `zh_pinyin.bin` and `NOTICE` to the mirror under the release tag below
# and record them in fono-voice/manifest.json (upstream URL, SHA-256, licence),
# then paste the printed catalog JSON into
# crates/fono-tts/voices/catalog.json.
#
# Usage: scripts/gen-pinyin-table.py [OUT_DIR]
#
# OUT_DIR defaults to `dev/pinyin-table/` (git-ignored, but outside the runtime
# cache, so a cleared `~/.cache` never loses the asset).

import hashlib
import json
import os
import struct
import sys

PINYIN_TAG = os.environ.get("PINYIN_TAG", "pinyin-1")
PINYIN_VERSION = "0.55.0"

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = sys.argv[1] if len(sys.argv) > 1 else os.path.join(REPO, "dev", "pinyin-table")

try:
    import pypinyin
    from pypinyin import Style, lazy_pinyin
except ImportError:
    sys.exit(
        "pypinyin is not installed. Run: "
        f"python3 -m venv tmp/venv && tmp/venv/bin/pip install pypinyin=={PINYIN_VERSION}"
    )

if pypinyin.__version__ != PINYIN_VERSION:
    sys.exit(
        f"pypinyin {pypinyin.__version__} is installed but this table is pinned to "
        f"{PINYIN_VERSION}. Install it with: pip install pypinyin=={PINYIN_VERSION}"
    )

PKG = os.path.dirname(pypinyin.__file__)


def tone3(text):
    return lazy_pinyin(text, style=Style.TONE3, neutral_tone_with_five=True)


def main():
    single_raw = json.load(open(os.path.join(PKG, "pinyin_dict.json"), encoding="utf-8"))
    phrase_raw = json.load(open(os.path.join(PKG, "phrases_dict.json"), encoding="utf-8"))

    # The pypinyin wheel carries the MIT pinyin-data / phrase-pinyin-data
    # revisions; pinning the wheel pins the data.
    single = {}
    for cp in single_raw:
        ch = chr(int(cp))
        if 0x3400 <= ord(ch) <= 0x9FFF:
            readings = tone3(ch)
            if readings:
                single[ch] = readings[0]

    phrases = {}
    for phrase in phrase_raw:
        if len(phrase) < 2:
            continue
        readings = tone3(phrase)
        if len(readings) != len(phrase):
            continue
        # Only phrases that beat the single-character defaults earn a row.
        if readings != [single.get(c) for c in phrase]:
            phrases[phrase] = readings

    syllables = sorted(
        {r for r in single.values()} | {r for rs in phrases.values() for r in rs}
    )
    index = {s: i for i, s in enumerate(syllables)}

    buf = bytearray(b"FZPY")
    buf += struct.pack("<H", 1)
    buf += struct.pack("<H", len(syllables))
    for s in syllables:
        raw = s.encode()
        buf += struct.pack("<B", len(raw)) + raw

    buf += struct.pack("<I", len(single))
    for ch in sorted(single, key=ord):
        buf += struct.pack("<IH", ord(ch), index[single[ch]])

    buf += struct.pack("<I", len(phrases))
    for phrase in sorted(phrases):
        cps = [ord(c) for c in phrase]
        buf += struct.pack("<B", len(cps))
        for cp in cps:
            buf += struct.pack("<I", cp)
        for reading in phrases[phrase]:
            buf += struct.pack("<H", index[reading])

    os.makedirs(OUT_DIR, exist_ok=True)
    path = os.path.join(OUT_DIR, "zh_pinyin.bin")
    with open(path, "wb") as f:
        f.write(buf)

    with open(os.path.join(OUT_DIR, "NOTICE"), "w", encoding="utf-8") as f:
        f.write(
            "zh_pinyin.bin is a derived work of the MIT-licensed pypinyin data.\n"
            "\n"
            "Upstream:\n"
            "  https://github.com/mozillazg/python-pinyin (MIT)\n"
            "  https://github.com/mozillazg/pinyin-data (MIT)\n"
            "  https://github.com/mozillazg/phrase-pinyin-data (MIT)\n"
            "\n"
            f"Generated with pypinyin {PINYIN_VERSION}, whose wheel carries the\n"
            "pinyin-data and phrase-pinyin-data revisions used here.\n"
            "\n"
            "The MIT License (MIT)\n"
            "\n"
            "Permission is hereby granted, free of charge, to any person obtaining a\n"
            'copy of this software and associated documentation files (the "Software"),\n'
            "to deal in the Software without restriction, including without limitation\n"
            "the rights to use, copy, modify, merge, publish, distribute, sublicense,\n"
            "and/or sell copies of the Software, and to permit persons to whom the\n"
            "Software is furnished to do so, subject to the following conditions:\n"
            "\n"
            "The above copyright notice and this permission notice shall be included in\n"
            "all copies or substantial portions of the Software.\n"
            "\n"
            'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\n'
            "IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\n"
            "FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\n"
            "AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\n"
            "LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING\n"
            "FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER\n"
            "DEALINGS IN THE SOFTWARE.\n"
        )

    sha = hashlib.sha256(buf).hexdigest()
    print(
        f"staged {path}: {len(buf)} bytes, {len(syllables)} syllables, "
        f"{len(single)} characters, {len(phrases)} phrases"
    )
    print(f"wrote {os.path.join(OUT_DIR, 'NOTICE')}")
    print()
    print(
        f"Upload both files to the mirror under release '{PINYIN_TAG}' and add them "
        "to fono-voice/manifest.json."
    )
    print("Then set the following in crates/fono-tts/voices/catalog.json:")
    print(
        json.dumps(
            {
                "pinyin": {
                    "release_tag": PINYIN_TAG,
                    "file": "zh_pinyin.bin",
                    "sha256": sha,
                    "size": len(buf),
                }
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
