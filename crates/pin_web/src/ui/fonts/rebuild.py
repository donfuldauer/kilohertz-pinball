"""Regenerate the browser menu face from epaint_default_fonts 0.37.0.

With fonttools 4.61.1 installed, run
python3 rebuild.py ~/.cargo/registry/src/*/epaint_default_fonts-0.37.0/fonts
The checked-in output keeps normal builds independent of Python.
"""
from hashlib import sha256
from pathlib import Path
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

HERE = Path(__file__).resolve().parent
SOURCE = "80307b8da7649aa4ee4d484b232140e3ce1ec0ca093073d3c53c8f5a5ced7a70"
NAME = "Ubuntu Light derivative Kilohertz"
OUTPUT = HERE / "UbuntuLight-derivative-Kilohertz.ttf"


def rebuild(folder):
    source = folder / "Ubuntu-Light.ttf"
    if sha256(source.read_bytes()).hexdigest() != SOURCE:
        raise ValueError("expected Ubuntu Light from epaint_default_fonts 0.37.0")
    # The egui quick menu contains fixed labels plus camera numbers.
    # Player titles use the DOM. Cabinet text uses the table's own fonts.
    # Keep Latin-1, punctuation, currency, arrows and mathematical symbols.
    ranges = ((0x20, 0xFF), (0x2000, 0x206F), (0x20A0, 0x20CF),
              (0x2190, 0x22FF), (0xFFFD, 0xFFFD))
    unicodes = ",".join(f"U+{start:04X}-{end:04X}" for start, end in ranges)
    subset.main([
        str(source), "--unicodes=" + unicodes, "--glyph-names",
        "--notdef-outline", "--layout-features=*", "--no-hinting", "--name-IDs=*",
        "--output-file=" + str(OUTPUT),
    ])
    font = TTFont(OUTPUT, recalcTimestamp=False)
    names = font["name"]
    # UFL 1.0 §2(c) requires an explicit derivative name.
    for index in (1, 4, 16):
        names.setName(NAME, index, 3, 1, 0x409)
    names.setName("Regular", 17, 3, 1, 0x409)
    names.setName("0.83;DAMA;" + OUTPUT.stem, 3, 3, 1, 0x409)
    names.setName(OUTPUT.stem, 6, 3, 1, 0x409)
    terms = (folder / "UFL.txt").read_text(encoding="utf-8")
    names.setName(terms, 13, 3, 1, 0x409)
    font.save(OUTPUT)

    original = TTFont(source)
    result = TTFont(OUTPUT)
    expected = {code: glyph for code, glyph in original.getBestCmap().items()
                if any(start <= code <= end for start, end in ranges)}
    assert result.getBestCmap() == expected
    # Include all string literals, even if a new label uses another script.
    import re
    overlay = (HERE.parent / "overlay.rs").read_text(encoding="utf-8")
    labels = "".join(re.findall(r'"([^"\n]*)"', overlay))
    assert set(map(ord, labels)) <= expected.keys(), "extend the quick menu font ranges"
    for glyph in result.getGlyphOrder():
        assert original["hmtx"].metrics[glyph] == result["hmtx"].metrics[glyph]
        def outline(face):
            table = face["glyf"]
            return table[glyph].getCoordinates(table)[:2]
        assert outline(result) == outline(original), glyph
    copyright_line = original["name"].getDebugName(0)
    assert result["name"].getDebugName(0) == copyright_line
    notice = HERE.parents[2] / "www" / "Ubuntu-Font-Licence.txt"
    notice.write_text(f"{NAME}\n{copyright_line}\n\n{terms}", encoding="utf-8", newline="\n")
    print(f"{len(result.getBestCmap())} mappings, {len(result.getGlyphOrder())} glyphs")


if __name__ == "__main__":
    rebuild(Path(sys.argv[1]))
