import { describe, expect, test } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import path from "path";
import {
  FontAxis,
  fontAxes,
  fontCodePoints,
  fontFeatures,
  fontNames,
} from "../../Woff2Font";

/*
 * INTER, SPLIT BY SCRIPT, AT ONE ADDRESS (#12399).
 *
 * Every page used to preload the whole of Inter, every script it draws, 352
 * KB, though most pages draw only Latin letters; and each part of the
 * product named its own copy at its own address, so a reader who went from
 * the docs to the API reference to the sign-in page to the Dashboard
 * downloaded it four times. Scripts/Fonts/subset-inter.py now splits it by
 * script into Common/Server/Static/Vendor/fonts/inter, each file named for
 * its content, and writes the two partials every page includes: an
 * @font-face for each subset, with the characters it draws as its
 * unicode-range, so a browser downloads a subset only for a page that shows
 * one of them; and the preload of latin. Every service serves the files at
 * /oneuptime-assets, on every host (Server/Utils/VendorAssets.ts).
 */

const PACKAGES: string = path.resolve(__dirname, "..", "..", "..", "..");
const VENDOR_FONTS: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Static",
  "Vendor",
  "fonts",
);
const SUBSETS_DIRECTORY: string = path.join(VENDOR_FONTS, "inter");
const SOURCE: string = path.join(VENDOR_FONTS, "InterVariable.woff2");
const PARTIALS: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Views",
  "Partials",
);
const FACES_PARTIAL: string = path.join(PARTIALS, "InterFontFaces.ejs");
const PRELOAD_PARTIAL: string = path.join(PARTIALS, "InterFontPreload.ejs");
const URL_PREFIX: string = "/oneuptime-assets/fonts/inter/";
const SUBSET_FILE_NAME: RegExp = /^inter-([a-z-]+)\.([0-9a-f]{10})\.woff2$/;

// What a page in English may download of Inter, in bytes (#12399).
const ENGLISH_PAGE_FONT_BUDGET: number = 120 * 1000;

/*
 * Google Fonts' subsets of Inter, in Google's order, after "symbols", every
 * other character Inter draws. Of two faces that hold a character, a browser
 * draws it from the one declared last: latin.
 */
const SUBSETS: Array<string> = [
  "symbols",
  "cyrillic-ext",
  "cyrillic",
  "greek-ext",
  "greek",
  "vietnamese",
  "latin-ext",
  "latin",
];

// Inter's private use area, which no text uses: in no subset.
const PRIVATE_USE_AREA: [number, number] = [0xe000, 0xf8ff];

/*
 * What the pages a visitor opens without the font in their cache write in
 * English: a status page, a public dashboard, the sign-in pages, and the
 * server's own pages (an on-call page acknowledged from an email).
 */
const ENGLISH_LOCALES: Array<string> = [
  "App/FeatureSet/StatusPage/src/Locales/en.json",
  "App/FeatureSet/PublicDashboard/src/Locales/en.json",
  "App/FeatureSet/Accounts/src/Locales/en.json",
  "Common/Server/Locales/en.json",
];

type Page = {
  file: string;
  preload: boolean;
  faces: boolean;
};

/*
 * Every page that draws in Inter, and which of the two partials it
 * includes. The API reference preloads in its head and declares its faces
 * in the styles its head includes.
 */
const PAGES: Array<Page> = [
  {
    file: "App/FeatureSet/Accounts/views/index.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/Dashboard/views/index.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/AdminDashboard/views/index.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/StatusPage/views/index.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/PublicDashboard/views/index.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/Docs/Views/Partials/Head.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "App/FeatureSet/APIReference/views/partials/head.ejs",
    preload: true,
    faces: false,
  },
  {
    file: "App/FeatureSet/APIReference/views/partials/styles.ejs",
    preload: false,
    faces: true,
  },
  {
    file: "App/FeatureSet/Identity/Views/Partials/Head.ejs",
    preload: true,
    faces: true,
  },
  {
    file: "Common/Server/Views/Partials/Head.ejs",
    preload: true,
    faces: true,
  },
];

type Face = {
  subset: string;
  body: string;
  sources: Array<string>;
  url: string;
  fileName: string;
  codePoints: Set<number>;
};

const read: (relative: string) => string = (relative: string): string => {
  return fs.readFileSync(path.join(PACKAGES, relative), "utf8");
};

// The characters of a unicode-range.
const codePointsOf: (unicodeRange: string) => Set<number> = (
  unicodeRange: string,
): Set<number> => {
  const codePoints: Set<number> = new Set<number>();

  for (const part of unicodeRange.split(",")) {
    const [start, end] = part.trim().replace(/^U\+/i, "").split("-") as [
      string,
      string | undefined,
    ];
    const last: number = parseInt(end || start, 16);

    for (
      let codePoint: number = parseInt(start, 16);
      codePoint <= last;
      codePoint++
    ) {
      codePoints.add(codePoint);
    }
  }

  return codePoints;
};

const hex: (codePoint: number) => string = (codePoint: number): string => {
  return `U+${codePoint.toString(16).toUpperCase().padStart(4, "0")}`;
};

const sorted: (codePoints: Iterable<number>) => Array<string> = (
  codePoints: Iterable<number>,
): Array<string> => {
  return [...codePoints]
    .sort((left: number, right: number): number => {
      return left - right;
    })
    .map(hex);
};

// The faces InterFontFaces.ejs declares, each after its "/* Inter, <subset> */".
const FACE_PATTERN: RegExp =
  /\/\* Inter, ([a-z-]+) \(\d+ KB\)\. \*\/\s*@font-face\s*\{([^}]*)\}/g;

const readFaces: () => Array<Face> = (): Array<Face> => {
  const faces: Array<Face> = [];

  for (const match of fs
    .readFileSync(FACES_PARTIAL, "utf8")
    .matchAll(FACE_PATTERN)) {
    const body: string = match[2]!;
    const sources: Array<string> = [...body.matchAll(/url\('([^']+)'\)/g)].map(
      (source: RegExpMatchArray): string => {
        return source[1]!;
      },
    );
    const unicodeRange: RegExpMatchArray | null = body.match(
      /unicode-range:\s*([^;]+);/,
    );
    const url: string = sources[0] || "";

    faces.push({
      subset: match[1]!,
      body,
      sources,
      url,
      fileName: url.slice(URL_PREFIX.length),
      codePoints: unicodeRange
        ? codePointsOf(unicodeRange[1]!)
        : new Set<number>(),
    });
  }

  return faces;
};

const FACES: Array<Face> = readFaces();

const faceOf: (subset: string) => Face = (subset: string): Face => {
  const face: Face | undefined = FACES.find((candidate: Face): boolean => {
    return candidate.subset === subset;
  });

  if (!face) {
    throw new Error(`InterFontFaces.ejs declares no ${subset} face`);
  }

  return face;
};

const fileOf: (face: Face) => Buffer = (face: Face): Buffer => {
  return fs.readFileSync(path.join(SUBSETS_DIRECTORY, face.fileName));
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

type Include = {
  target: string;
  index: number;
};

// The partials a template includes, as files, and where it includes them.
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

describe("Inter, split by script, at one address (#12399)", () => {
  const source: Buffer = fs.readFileSync(SOURCE);

  test("the faces partial declares a face for each subset, latin last", () => {
    expect(
      FACES.map((face: Face): string => {
        return face.subset;
      }),
    ).toEqual(SUBSETS);
    // No face the pattern above missed.
    expect(
      fs.readFileSync(FACES_PARTIAL, "utf8").match(/@font-face\s*\{/g),
    ).toHaveLength(SUBSETS.length);
  });

  test.each(SUBSETS)(
    "the %s face is Inter, every weight, swapped in, from its own file at /oneuptime-assets, for the characters it declares",
    (subset: string) => {
      const face: Face = faceOf(subset);

      expect(face.body).toMatch(/font-family:\s*'Inter';/);
      expect(face.body).toMatch(/font-style:\s*normal;/);
      expect(face.body).toMatch(/font-weight:\s*100 900;/);
      expect(face.body).toMatch(/font-display:\s*swap;/);
      expect(face.body).toContain(
        `src: url('${face.url}') format('woff2') tech('variations'),`,
      );
      expect(face.body).toContain(
        `url('${face.url}') format('woff2-variations');`,
      );
      expect(face.sources).toEqual([face.url, face.url]);
      expect(face.url.startsWith(URL_PREFIX)).toBe(true);
      expect(face.fileName.match(SUBSET_FILE_NAME)?.[1]).toBe(subset);
      expect(face.codePoints.size).toBeGreaterThan(0);
    },
  );

  test.each(SUBSETS)(
    "the %s file is there, a WOFF2, named for its content",
    (subset: string) => {
      const face: Face = faceOf(subset);
      const file: Buffer = fileOf(face);

      expect(file.subarray(0, 4).toString("latin1")).toBe("wOF2");
      // A name names one set of bytes for all time: it is kept a year, immutable.
      expect(face.fileName.match(SUBSET_FILE_NAME)?.[2]).toBe(
        crypto.createHash("sha256").update(file).digest("hex").slice(0, 10),
      );
    },
  );

  test("the folder holds the files the faces name, and no subset of an earlier Inter", () => {
    expect(fs.readdirSync(SUBSETS_DIRECTORY).sort()).toEqual(
      FACES.map((face: Face): string => {
        return face.fileName;
      }).sort(),
    );
  });

  test.each(SUBSETS)(
    "the %s file draws exactly the characters its face declares, so a browser never downloads it for one it does not draw",
    (subset: string) => {
      const face: Face = faceOf(subset);
      const drawn: Set<number> = fontCodePoints(fileOf(face));

      expect({
        subset,
        declaredNotDrawn: sorted(
          [...face.codePoints].filter((codePoint: number): boolean => {
            return !drawn.has(codePoint);
          }),
        ),
        drawnNotDeclared: sorted(
          [...drawn].filter((codePoint: number): boolean => {
            return !face.codePoints.has(codePoint);
          }),
        ),
      }).toEqual({ subset, declaredNotDrawn: [], drawnNotDeclared: [] });
    },
  );

  test("together the subsets draw every character Inter draws but its private use area", () => {
    const drawn: Set<number> = fontCodePoints(source);
    const declared: Set<number> = new Set<number>(
      FACES.flatMap((face: Face): Array<number> => {
        return [...face.codePoints];
      }),
    );

    expect(drawn.size).toBeGreaterThan(2000);
    expect(
      sorted(
        [...drawn].filter((codePoint: number): boolean => {
          const isPrivate: boolean =
            codePoint >= PRIVATE_USE_AREA[0] &&
            codePoint <= PRIVATE_USE_AREA[1];

          return !isPrivate && !declared.has(codePoint);
        }),
      ),
    ).toEqual([]);
  });

  test.each(SUBSETS)(
    "the %s file keeps both of Inter's axes, every weight and optical size",
    (subset: string) => {
      const axes: Array<FontAxis> = fontAxes(source);

      expect(axes).toEqual([
        { tag: "opsz", minimum: 14, default: 14, maximum: 32 },
        { tag: "wght", minimum: 100, default: 400, maximum: 900 },
      ]);
      expect(fontAxes(fileOf(faceOf(subset)))).toEqual(axes);
    },
  );

  test("every OpenType feature Inter has is kept, and latin keeps all but the variants of letters it does not draw", () => {
    const latin: Buffer = fileOf(faceOf("latin"));

    for (const table of ["GSUB", "GPOS"] as const) {
      const features: Array<string> = [...fontFeatures(source, table)].sort();
      const kept: Set<string> = new Set<string>(
        FACES.flatMap((face: Face): Array<string> => {
          return [...fontFeatures(fileOf(face), table)];
        }),
      );
      const latinFeatures: Set<string> = fontFeatures(latin, table);

      expect(features.length).toBeGreaterThan(3);
      expect([table, [...kept].sort()]).toEqual([table, features]);
      /*
       * A subset drops a feature with nothing left to do in it: here only a
       * character variant (cvNN) of a letter of another script.
       */
      expect([
        table,
        features.filter((feature: string): boolean => {
          return !latinFeatures.has(feature) && !(/^cv\d\d$/).test(feature);
        }),
      ]).toEqual([table, []]);
    }

    // What the product's styles ask of it: tabular-nums, proportional-nums.
    expect(fontFeatures(latin, "GSUB").has("tnum")).toBe(true);
    expect(fontFeatures(latin, "GSUB").has("pnum")).toBe(true);
    expect(fontFeatures(latin, "GPOS").has("kern")).toBe(true);
  });

  test.each(SUBSETS)(
    "the %s file carries Inter's copyright notice, its name and its licence's address",
    (subset: string) => {
      const inter: Map<number, Array<string>> = fontNames(source);
      const names: Map<number, Array<string>> = fontNames(
        fileOf(faceOf(subset)),
      );

      expect(inter.get(0)).toContain("Copyright 2016 The Inter Project Authors");

      // 0 the copyright notice, 1 the family, 13 the licence, 14 its address.
      for (const nameId of [0, 1, 13, 14]) {
        expect([nameId, names.get(nameId)]).toEqual([
          nameId,
          inter.get(nameId),
        ]);
      }
    },
  );

  test("a page in English downloads latin alone: the one preloaded, within the budget", () => {
    const latin: Face = faceOf("latin");

    expect(fs.readFileSync(PRELOAD_PARTIAL, "utf8").match(/<link [^>]*>/g))
      .toEqual([
        `<link rel="preload" href="${latin.url}" as="font" type="font/woff2" crossorigin>`,
      ]);
    expect(fileOf(latin).byteLength).toBeLessThanOrEqual(
      ENGLISH_PAGE_FONT_BUDGET,
    );
  });

  test("every character a status page, a public dashboard, the sign-in pages and the server's pages write in English is in latin", () => {
    const latin: Face = faceOf("latin");
    const elsewhere: Set<string> = new Set<string>();
    let characters: number = 0;

    for (const file of ENGLISH_LOCALES) {
      for (const text of leaves(JSON.parse(read(file)))) {
        for (const character of text) {
          const codePoint: number = character.codePointAt(0)!;

          characters++;

          // The face declared last that holds it is latin: drawn from latin.
          if (latin.codePoints.has(codePoint)) {
            continue;
          }

          const face: Face | undefined = FACES.find(
            (candidate: Face): boolean => {
              return candidate.codePoints.has(codePoint);
            },
          );

          // Not drawn by Inter at all (an emoji): no subset is downloaded for it.
          if (face) {
            elsewhere.add(
              `${hex(codePoint)} ${character} in ${file} is in Inter's ${face.subset} subset, so a page showing it downloads that too: add it to LATIN_ADDITIONS in Scripts/Fonts/subset-inter.py and run the script`,
            );
          }
        }
      }
    }

    expect(characters).toBeGreaterThan(10000);
    expect([...elsewhere]).toEqual([]);
  });

  test.each(PAGES)(
    "$file names Inter only through the shared partials",
    (page: Page) => {
      const template: string = read(page.file);
      const includes: Array<Include> = includesOf(page.file);
      const preloads: Array<Include> = includes.filter(
        (include: Include): boolean => {
          return include.target === PRELOAD_PARTIAL;
        },
      );
      const faces: Array<Include> = includes.filter(
        (include: Include): boolean => {
          return include.target === FACES_PARTIAL;
        },
      );

      expect(preloads).toHaveLength(page.preload ? 1 : 0);
      expect(faces).toHaveLength(page.faces ? 1 : 0);

      // CSS, so inside a <style> element.
      for (const include of faces) {
        const before: string = template.slice(0, include.index);

        expect(before.lastIndexOf("<style")).toBeGreaterThan(
          before.lastIndexOf("</style>"),
        );
      }

      expect(template).not.toContain("InterVariable");

      /*
       * No Inter face of its own: Arabic script's is a partial too
       * (ArabicScriptFontFace.ejs, #12653).
       */
      expect(
        [...template.matchAll(/@font-face\s*\{([^}]*)\}/g)].filter(
          (face: RegExpMatchArray): boolean => {
            return face[1]!.match(/font-family:\s*'Inter'/) !== null;
          },
        ),
      ).toEqual([]);
    },
  );

  test("the only Inter in the tree is the source the subsets are written from", () => {
    const copies: Array<string> = filesUnder(PACKAGES)
      .filter((file: string): boolean => {
        if (path.basename(file) === "InterVariable.woff2") {
          return true;
        }

        // A copy under another name.
        return (
          file.endsWith(".woff2") &&
          fs.statSync(file).size === source.byteLength &&
          fs.readFileSync(file).equals(source)
        );
      })
      .map((file: string): string => {
        return path.relative(PACKAGES, file).split(path.sep).join("/");
      });

    expect(copies).toEqual(["Common/Server/Static/Vendor/fonts/InterVariable.woff2"]);
  });
});
