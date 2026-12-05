import { describe, expect, test } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import path from "path";
import { fontNames } from "../../Woff2Font";

/*
 * ARABIC SCRIPT IN ONEUPTIME'S OWN FONT.
 *
 * Inter has no Arabic letters, so an Arabic or Persian page used to draw its
 * words in whatever font the reader's system had: a different face, height
 * and weight on every machine, and on some no medium or semibold at all.
 * Every page now declares a second 'Inter' face, Vazirmatn's Arabic subset,
 * with an Arabic unicode-range: a font list that names Inter draws Arabic
 * script in it, and only a page that shows an Arabic letter downloads it.
 * Served from the install itself, never a font CDN.
 *
 * One file for the whole product (#12653). Each part used to name its own
 * copy at its own address, and a browser caches by address: a reader who
 * opened a status page, signed in and opened the Dashboard downloaded the
 * same 46 KB three times. Every page now includes one partial, which names
 * one file at /oneuptime-assets, served on every host and named for its
 * content, so it is kept a year and a new Vazirmatn arrives at a new address.
 */

const PACKAGES: string = path.resolve(__dirname, "..", "..", "..", "..");

const PARTIALS: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Views",
  "Partials",
);
const ARABIC_FACE_PARTIAL: string = path.join(
  PARTIALS,
  "ArabicScriptFontFace.ejs",
);
// Inter's own faces, which every page includes (#12399).
const INTER_FACES_PARTIAL: string = path.join(PARTIALS, "InterFontFaces.ejs");
const INTER_SUBSETS_URL: string = "/oneuptime-assets/fonts/inter/";
const INTER_SOURCE: string =
  "Common/Server/Static/Vendor/fonts/InterVariable.woff2";

// The one Vazirmatn, where every service serves it (Utils/VendorAssets.ts).
const FONT_DIRECTORY: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Static",
  "Vendor",
  "fonts",
  "vazirmatn",
);
const FONT_URL_PREFIX: string = "/oneuptime-assets/fonts/vazirmatn/";
const FONT_NAME_PATTERN: RegExp = /^vazirmatn-arabic\.([0-9a-f]{10})\.woff2$/;

// Every page that draws Arabic script in Vazirmatn.
const PAGES: Array<string> = [
  "App/FeatureSet/Dashboard/views/index.ejs",
  "App/FeatureSet/Accounts/views/index.ejs",
  "App/FeatureSet/AdminDashboard/views/index.ejs",
  "App/FeatureSet/PublicDashboard/views/index.ejs",
  "App/FeatureSet/StatusPage/views/index.ejs",
  "Common/Server/Views/Partials/Head.ejs",
  "App/FeatureSet/Identity/Views/Partials/Head.ejs",
  // Its right-to-left pages only (App/Tests/FeatureSet/Docs/PersianDocsFont.test.ts).
  "App/FeatureSet/Docs/Views/Partials/Head.ejs",
];

const LOCALE_DIRECTORIES: Array<string> = [
  "App/FeatureSet/Dashboard/src/Locales",
  "App/FeatureSet/StatusPage/src/Locales",
  "App/FeatureSet/Accounts/src/Locales",
  "App/FeatureSet/AdminDashboard/src/Locales",
  "App/FeatureSet/PublicDashboard/src/Locales",
  "Common/Server/Locales",
];

const RIGHT_TO_LEFT_LOCALES: Array<string> = ["ar", "fa"];

const read: (relative: string) => string = (relative: string): string => {
  return fs.readFileSync(path.join(PACKAGES, relative), "utf8");
};

type Include = {
  target: string;
  index: number;
};

// The partials a page includes, by file, where it includes them.
const includesOf: (relative: string) => Array<Include> = (
  relative: string,
): Array<Include> => {
  const directory: string = path.dirname(path.join(PACKAGES, relative));

  return [...read(relative).matchAll(/include\('([^']+)'/g)].map(
    (match: RegExpMatchArray): Include => {
      return {
        target: path.resolve(directory, `${match[1]!}.ejs`),
        index: match.index!,
      };
    },
  );
};

// A page's source with the two font partials' CSS in place of their includes.
const withFontFaces: (relative: string) => string = (
  relative: string,
): string => {
  const directory: string = path.dirname(path.join(PACKAGES, relative));

  return read(relative).replace(
    /<%-\s*include\('([^']+)'\)\s*-?%>/g,
    (include: string, target: string): string => {
      const file: string = path.resolve(directory, `${target}.ejs`);

      return file === INTER_FACES_PARTIAL || file === ARABIC_FACE_PARTIAL
        ? fs.readFileSync(file, "utf8")
        : include;
    },
  );
};

// Every @font-face block of a page, as its body text.
const fontFaces: (source: string) => Array<string> = (
  source: string,
): Array<string> => {
  return [...source.matchAll(/@font-face\s*\{([^}]*)\}/g)].map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
};

type CodePointRange = [number, number];

const parseUnicodeRange: (face: string) => Array<CodePointRange> = (
  face: string,
): Array<CodePointRange> => {
  const declaration: RegExpMatchArray | null = face.match(
    /unicode-range:\s*([^;]+);/,
  );

  if (!declaration) {
    return [];
  }

  return declaration[1]!.split(",").map((part: string): CodePointRange => {
    const [start, end] = part.trim().replace(/^U\+/i, "").split("-") as [
      string,
      string | undefined,
    ];

    return [parseInt(start, 16), parseInt(end || start, 16)];
  });
};

const isCovered: (
  codePoint: number,
  ranges: Array<CodePointRange>,
) => boolean = (codePoint: number, ranges: Array<CodePointRange>): boolean => {
  return ranges.some((range: CodePointRange): boolean => {
    return codePoint >= range[0] && codePoint <= range[1];
  });
};

// Every string of a locale tree.
const leaves: (tree: unknown) => Array<string> = (
  tree: unknown,
): Array<string> => {
  if (typeof tree === "string") {
    return [tree];
  }

  if (tree && typeof tree === "object") {
    return Object.values(tree as Record<string, unknown>).flatMap(leaves);
  }

  return [];
};

// An @font-face of the Inter family, and a file of Vazirmatn's by its name.
const INTER_FAMILY: RegExp = /font-family:\s*'Inter'/;
const VAZIRMATN_FILE: RegExp = /vazirmatn/i;

// Every file under a directory, but what is installed or built there.
const SKIPPED_DIRECTORIES: Array<string> = [
  "node_modules",
  "build",
  "dist",
  "test-results",
  "playwright-report",
];

const filesUnder: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (
      SKIPPED_DIRECTORIES.includes(entry.name) ||
      entry.name.startsWith(".")
    ) {
      continue;
    }

    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...filesUnder(full));
    } else if (entry.isFile()) {
      files.push(full);
    }
  }

  return files;
};

// Arabic-script letters and marks: the blocks a font has to draw them from.
const ARABIC_SCRIPT: RegExp =
  /[\u0600-\u06FF\u0750-\u077F\u0870-\u089F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/u;

describe("Arabic script in OneUptime's own font", () => {
  const partial: string = fs.readFileSync(ARABIC_FACE_PARTIAL, "utf8");
  const faces: Array<string> = fontFaces(partial);
  const face: string = faces[0] || "";
  const ranges: Array<CodePointRange> = parseUnicodeRange(face);
  const fontFiles: Array<string> = fs.readdirSync(FONT_DIRECTORY);
  const fontFile: string = path.join(FONT_DIRECTORY, fontFiles[0] || "");

  test("the partial declares Vazirmatn as an Arabic-script face of Inter, from the one file at /oneuptime-assets", () => {
    expect(faces).toHaveLength(1);
    expect(fontFiles).toHaveLength(1);

    const url: string = `${FONT_URL_PREFIX}${fontFiles[0]!}`;

    expect(face).toMatch(/font-family:\s*'Inter';/);
    expect(face).toMatch(/font-style:\s*normal;/);
    expect(face).toMatch(/font-weight:\s*100 900;/);
    expect(face).toMatch(/font-display:\s*swap;/);
    expect(face).toContain(`url('${url}') format('woff2') tech('variations')`);
    expect(face).toContain(`url('${url}') format('woff2-variations')`);
    // The one address: nothing else, and never a font CDN.
    expect(
      [...face.matchAll(/url\('([^']+)'\)/g)].map(
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
    ).toEqual([url, url]);
  });

  test("the file is named for its content, so its address names one set of bytes for all time", () => {
    const name: string = fontFiles[0]!;
    const content: Buffer = fs.readFileSync(fontFile);
    const hash: string = crypto
      .createHash("sha256")
      .update(content)
      .digest("hex")
      .slice(0, 10);

    expect(name).toMatch(FONT_NAME_PATTERN);
    // A new Vazirmatn is named for its own content, and the partial names it.
    expect(name).toBe(`vazirmatn-arabic.${hash}.woff2`);
    expect(content.subarray(0, 4).toString("latin1")).toBe("wOF2");
    expect(content.byteLength).toBeGreaterThan(10_000);
    expect(content.byteLength).toBeLessThan(64 * 1024);
  });

  test.each(PAGES)(
    "%s includes the shared face after Inter's, in its <style>, and declares none of its own",
    (page: string) => {
      const template: string = read(page);
      const includes: Array<Include> = includesOf(page);
      const arabic: Array<Include> = includes.filter(
        (include: Include): boolean => {
          return include.target === ARABIC_FACE_PARTIAL;
        },
      );
      const inter: Array<Include> = includes.filter(
        (include: Include): boolean => {
          return include.target === INTER_FACES_PARTIAL;
        },
      );

      expect(arabic).toHaveLength(1);
      expect(inter).toHaveLength(1);
      expect(arabic[0]!.index).toBeGreaterThan(inter[0]!.index);

      // CSS, so inside a <style> element.
      const before: string = template.slice(0, arabic[0]!.index);

      expect(before.lastIndexOf("<style")).toBeGreaterThan(
        before.lastIndexOf("</style>"),
      );

      // No face of its own, so no copy at an address of its own.
      expect(
        fontFaces(template).filter((own: string): boolean => {
          return INTER_FAMILY.test(own);
        }),
      ).toEqual([]);
      expect(template).not.toContain("VazirmatnArabicVariable");

      // As the browser reads it: Inter's subsets, then Vazirmatn, tried first.
      const pageFaces: Array<string> = fontFaces(withFontFaces(page));
      const interIndexes: Array<number> = pageFaces
        .map((candidate: string, index: number): number => {
          return candidate.includes(INTER_SUBSETS_URL) ? index : -1;
        })
        .filter((index: number): boolean => {
          return index >= 0;
        });
      const arabicIndexes: Array<number> = pageFaces
        .map((candidate: string, index: number): number => {
          return candidate.includes(FONT_URL_PREFIX) ? index : -1;
        })
        .filter((index: number): boolean => {
          return index >= 0;
        });

      expect(interIndexes.length).toBeGreaterThan(5);
      expect(arabicIndexes).toHaveLength(1);
      expect(arabicIndexes[0]).toBeGreaterThan(Math.max(...interIndexes));
    },
  );

  test("Inter's faces leave Arabic script to it: none holds a character of its range", () => {
    const interFaces: Array<string> = fontFaces(
      fs.readFileSync(INTER_FACES_PARTIAL, "utf8"),
    );

    expect(interFaces.length).toBeGreaterThan(5);

    for (const interFace of interFaces) {
      const overlapping: Array<CodePointRange> = parseUnicodeRange(
        interFace,
      ).filter((interRange: CodePointRange): boolean => {
        return ranges.some((range: CodePointRange): boolean => {
          return interRange[0] <= range[1] && range[0] <= interRange[1];
        });
      });

      expect(overlapping).toEqual([]);
    }
  });

  test("only Arabic script is in the range: an English page never downloads it", () => {
    expect(ranges.length).toBeGreaterThan(0);

    // Latin, digits, punctuation, the isolates and marks the product writes.
    const english: Array<number> = [
      ...Array.from({ length: 0x250 }, (_value: unknown, index: number) => {
        return index;
      }),
      0x2010,
      0x2011,
      0x2013,
      0x2014,
      0x2018,
      0x2019,
      0x201c,
      0x201d,
      0x2026,
      0x200e,
      0x200f,
      0x2066,
      0x2067,
      0x2068,
      0x2069,
      0x00b7,
      0x20ac,
    ];

    expect(
      english.filter((codePoint: number): boolean => {
        return isCovered(codePoint, ranges);
      }),
    ).toEqual([]);
  });

  test("the range covers every Arabic-script letter the Arabic and Persian locale files write", () => {
    const uncovered: Set<string> = new Set<string>();
    let letters: number = 0;

    for (const directory of LOCALE_DIRECTORIES) {
      for (const code of RIGHT_TO_LEFT_LOCALES) {
        const file: string = path.join(directory, `${code}.json`);

        for (const text of leaves(JSON.parse(read(file)))) {
          for (const character of text) {
            if (!ARABIC_SCRIPT.test(character)) {
              continue;
            }

            letters++;

            if (!isCovered(character.codePointAt(0)!, ranges)) {
              uncovered.add(
                `U+${character.codePointAt(0)!.toString(16).toUpperCase()} in ${file}`,
              );
            }
          }
        }
      }
    }

    expect(letters).toBeGreaterThan(1000);
    expect([...uncovered]).toEqual([]);
  });

  test("the range keeps the joiners Persian words are written with inside the face", () => {
    /*
     * ZWNJ (U+200C) splits a Persian word without a space; drawn by another
     * font it would break the word's shaping.
     */
    expect(isCovered(0x200c, ranges)).toBe(true);
    expect(isCovered(0x200d, ranges)).toBe(true);
  });

  test("it is the only Vazirmatn in the tree: no part of the product ships a copy of its own", () => {
    const font: Buffer = fs.readFileSync(fontFile);
    const copies: Array<string> = filesUnder(PACKAGES)
      .filter((file: string): boolean => {
        if (VAZIRMATN_FILE.test(path.basename(file))) {
          return true;
        }

        // A copy under another name.
        return (
          file.endsWith(".woff2") &&
          fs.statSync(file).size === font.byteLength &&
          fs.readFileSync(file).equals(font)
        );
      })
      .map((file: string): string => {
        return path.relative(PACKAGES, file).split(path.sep).join("/");
      });

    expect(copies).toEqual([
      path.relative(PACKAGES, fontFile).split(path.sep).join("/"),
    ]);
  });

  test("the vendored assets README lists the font, its authors and its licence", () => {
    const readme: string = read("Common/Server/Static/Vendor/README.md");

    /*
     * By the name it has on disk: code scanning skips this directory, and
     * Tests/Ops/CodeQlWorkflow.test.js reads each file Contents lists by that
     * very name.
     */
    expect(readme).toContain(`\`fonts/vazirmatn/${path.basename(fontFile)}\``);
    expect(readme).toContain("SIL Open Font License 1.1");
    expect(readme).toContain("Copyright 2015 The Vazirmatn Project Authors");
  });

  test("the font file carries its own copyright notice and its licence's address", () => {
    const names: Map<number, Array<string>> = fontNames(
      fs.readFileSync(fontFile),
    );

    expect(names.get(0)).toContain(
      "Copyright 2015 The Vazirmatn Project Authors (https://github.com/rastikerdar/vazirmatn)",
    );
    expect(names.get(1)).toContain("Vazirmatn");
    expect(names.get(14)).toContain("https://scripts.sil.org/OFL");
  });

  test("the name reader reads Inter's own notice too, so a font without one would fail", () => {
    const names: Map<number, Array<string>> = fontNames(
      fs.readFileSync(path.join(PACKAGES, INTER_SOURCE)),
    );

    expect(names.get(0)).toContain("Copyright 2016 The Inter Project Authors");
    expect(names.get(0)).not.toContain(
      "Copyright 2015 The Vazirmatn Project Authors (https://github.com/rastikerdar/vazirmatn)",
    );
    expect(names.get(14)).toContain("http://scripts.sil.org/OFL");
  });
});
