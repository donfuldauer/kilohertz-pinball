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
    # Keep every glyph and the complete shaping rules. Only the grid-fitting
    # programs and legacy device metrics are unnecessary for the browser menu.
    subset.main([
        str(source), "--glyphs=*", "--retain-gids", "--glyph-names",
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
    assert result.getBestCmap() == original.getBestCmap()
    assert result.getGlyphOrder() == original.getGlyphOrder()
    assert result["hmtx"].metrics == original["hmtx"].metrics
    for glyph in original.getGlyphOrder():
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
