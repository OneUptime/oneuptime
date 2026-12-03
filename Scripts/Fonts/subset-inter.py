#!/usr/bin/env python3
"""
Splits Inter into the subsets OneUptime's pages load (#12399).

packages/Common/Server/Static/Vendor/fonts/InterVariable.woff2 is the one
Inter in the tree: the variable font, both its axes (weight and optical
size), every script it draws, 352 KB. Every page used to preload all of it,
though most draw only Latin letters, and each part of the product named its
own copy at its own URL, so a reader who went from the docs to the API
reference to the sign-in page to the Dashboard downloaded it four times.

This writes Inter split as Google Fonts splits it - latin, latin-ext,
cyrillic, cyrillic-ext, greek, greek-ext and vietnamese, latin with the few
other characters OneUptime's English pages write (LATIN_ADDITIONS) - and
"symbols": every other character Inter draws (more arrows, mathematical
operators, ...), except its private use area, which no text uses. Each
subset keeps both axes
and every OpenType feature (tabular figures among them), and is named for
its content - fonts/inter/inter-<subset>.<hash>.woff2, which every service
serves at /oneuptime-assets on every host, kept a year and immutable
(Common/Server/Utils/VendorAssets.ts). It then writes the two partials every
page includes, in Common/Server/Views/Partials:

  - InterFontFaces.ejs, an @font-face rule for each subset with its
    unicode-range, so a browser downloads a subset only when the page shows
    one of its characters;
  - InterFontPreload.ejs, the preload of latin, which almost every page
    draws.

Run it again when InterVariable.woff2 changes, from the repository's root:

    docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp \\
      -v "$PWD:/repo" -w /repo python:3.13-slim sh -c \\
      "pip install --quiet --user fonttools==4.60.1 brotli==1.1.0 \\
       && python Scripts/Fonts/subset-inter.py"

It removes the subsets of an earlier run that it no longer writes.
"""

import hashlib
import io
import os
import re
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

REPOSITORY = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FONTS = os.path.join(REPOSITORY, "packages", "Common", "Server", "Static", "Vendor", "fonts")
PARTIALS = os.path.join(REPOSITORY, "packages", "Common", "Server", "Views", "Partials")
SOURCE = os.path.join(FONTS, "InterVariable.woff2")

# Where the subsets go: a folder of their own, which the folder's README
# names as one (Static/Vendor/README.md).
SUBSETS_DIRECTORY = os.path.join(FONTS, "inter")

# Where every service serves SUBSETS_DIRECTORY (VendorAssets.ts:
# VendorAssetsRoute is Static/Vendor's address).
URL_PREFIX = "/oneuptime-assets/fonts/inter"

# Google Fonts' subsets of Inter, in Google's order: a character in two of
# them is drawn from the one declared last.
SUBSETS = [
    ("cyrillic-ext", "U+0460-052F, U+1C80-1C8A, U+20B4, U+2DE0-2DFF, U+A640-A69F, U+FE2E-FE2F"),
    ("cyrillic", "U+0301, U+0400-045F, U+0490-0491, U+04B0-04B1, U+2116"),
    ("greek-ext", "U+1F00-1FFF"),
    ("greek", "U+0370-0377, U+037A-037F, U+0384-038A, U+038C, U+038E-03A1, U+03A3-03FF"),
    (
        "vietnamese",
        "U+0102-0103, U+0110-0111, U+0128-0129, U+0168-0169, U+01A0-01A1, U+01AF-01B0, "
        "U+0300-0301, U+0303-0304, U+0308-0309, U+0323, U+0329, U+1EA0-1EF9, U+20AB",
    ),
    (
        "latin-ext",
        "U+0100-02BA, U+02BD-02C5, U+02C7-02CC, U+02CE-02D7, U+02DD-02FF, U+0304, U+0308, "
        "U+0329, U+1D00-1DBF, U+1E00-1E9F, U+1EF2-1EFF, U+2020, U+20A0-20AB, U+20AD-20C0, "
        "U+2113, U+2C60-2C7F, U+A720-A7FF",
    ),
    (
        "latin",
        "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, "
        "U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, "
        "U+FEFF, U+FFFD",
    ),
]

# What OneUptime's English pages write beyond Google's latin, all of it drawn
# by Inter: arrows (-> alone is in hundreds of the Dashboard's strings), the
# keys its shortcuts name (return, command, control, option, shift, tab,
# delete), comparisons (not equal, at most, at least), a check mark, and the
# Greek mu and sigma its durations and statistics are written with (us, the
# standard deviation). Held in latin too, so an English page never
# downloads a second subset for one of them.
LATIN_ADDITIONS = (
    "U+03BC, U+03C3, U+2190-2193, U+21B5, U+21E5, U+21E7, U+2260, U+2264-2265, "
    "U+2303, U+2318, U+2325-2326, U+232B, U+2713"
)

# The one every page preloads.
PRELOADED = "latin"

PRIVATE_USE = range(0xE000, 0xF900)


def parse(ranges):
    codepoints = set()
    for part in ranges.split(","):
        part = part.strip()[2:]
        start, _, end = part.partition("-")
        codepoints.update(range(int(start, 16), int(end or start, 16) + 1))
    return codepoints


def unicode_range(codepoints):
    runs = []
    for codepoint in sorted(codepoints):
        if runs and codepoint == runs[-1][1] + 1:
            runs[-1][1] = codepoint
        else:
            runs.append([codepoint, codepoint])
    return ", ".join(
        f"U+{start:04X}" if start == end else f"U+{start:04X}-{end:04X}" for start, end in runs
    )


def subset_of(codepoints):
    options = subset.Options()
    options.flavor = "woff2"
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.notdef_outline = True
    # The source's own timestamp, not the time of the run: the same Inter
    # always makes the same files, under the same names.
    font = TTFont(SOURCE, recalcTimestamp=False)
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(unicodes=codepoints)
    subsetter.subset(font)
    out = io.BytesIO()
    font.save(out)
    return out.getvalue()


def main():
    drawn = set(TTFont(SOURCE).getBestCmap())
    planned = [
        (name, parse(ranges) | (parse(LATIN_ADDITIONS) if name == PRELOADED else set()))
        for name, ranges in SUBSETS
    ]
    covered = set().union(*(codepoints for _, codepoints in planned))
    symbols = {codepoint for codepoint in drawn - covered if codepoint not in PRIVATE_USE}
    planned.insert(0, ("symbols", symbols))

    os.makedirs(SUBSETS_DIRECTORY, exist_ok=True)

    written = []
    for name, codepoints in planned:
        # Declared with exactly the characters it draws, so a browser never
        # downloads a subset for a character that is not in it.
        held = codepoints & drawn
        data = subset_of(held)
        file_name = f"inter-{name}.{hashlib.sha256(data).hexdigest()[:10]}.woff2"
        with open(os.path.join(SUBSETS_DIRECTORY, file_name), "wb") as handle:
            handle.write(data)
        written.append((name, file_name, unicode_range(held), len(data)))
        print(f"{file_name:40} {len(data) / 1024:6.1f} KiB")

    keep = {file_name for _, file_name, _, _ in written}
    for file_name in os.listdir(SUBSETS_DIRECTORY):
        if re.fullmatch(r"inter-[a-z-]+\.[0-9a-f]{10}\.woff2", file_name) and file_name not in keep:
            os.remove(os.path.join(SUBSETS_DIRECTORY, file_name))
            print(f"removed {file_name}")

    def header(*lines):
        return (
            "<%#\n"
            + "".join(f"  {line}\n" for line in lines)
            + "\n"
            "  Written by Scripts/Fonts/subset-inter.py from\n"
            "  Common/Server/Static/Vendor/fonts/InterVariable.woff2 (#12399): run\n"
            "  the script again rather than edit this file.\n"
            "-%>\n"
        )

    faces = []
    for name, file_name, declared, size in written:
        url = f"{URL_PREFIX}/{file_name}"
        faces.append(
            f"/* Inter, {name} ({round(size / 1024)} KB). */\n"
            "@font-face {\n"
            "  font-family: 'Inter';\n"
            "  font-style: normal;\n"
            "  font-weight: 100 900;\n"
            "  font-display: swap;\n"
            f"  src: url('{url}') format('woff2') tech('variations'),\n"
            f"       url('{url}') format('woff2-variations');\n"
            f"  unicode-range: {declared};\n"
            "}\n"
        )

    with open(os.path.join(PARTIALS, "InterFontFaces.ejs"), "w") as handle:
        handle.write(
            header(
                "Inter, split by script: an @font-face for each subset, with the",
                "characters it draws as its unicode-range, so a browser downloads a",
                "subset only when the page shows one of them. CSS, for inside a",
                "page's <style>. Every service serves the subsets at /oneuptime-assets",
                "on every host, so every part of the product names the same files.",
            )
            + "".join(faces)
        )

    preloaded = next(file_name for name, file_name, _, _ in written if name == PRELOADED)
    with open(os.path.join(PARTIALS, "InterFontPreload.ejs"), "w") as handle:
        handle.write(
            header(
                "The latin subset of Inter, which almost every page draws, asked for",
                "with the page rather than once its styles are read.",
            )
            + f'<link rel="preload" href="{URL_PREFIX}/{preloaded}" as="font" type="font/woff2" crossorigin>\n'
        )


if __name__ == "__main__":
    # Python orders a set of strings differently on every run unless told
    # not to, and the subsetter walks sets of glyph names: one order for
    # every run, so the files do not change when Inter has not.
    if os.environ.get("PYTHONHASHSEED") != "0":
        os.environ["PYTHONHASHSEED"] = "0"
        os.execv(sys.executable, [sys.executable, *sys.argv])
    main()
