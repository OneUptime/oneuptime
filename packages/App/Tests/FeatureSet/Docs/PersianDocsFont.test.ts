import DocsFeatureSet from "../../../FeatureSet/Docs/Index";
import {
  DocsLanguage,
  SUPPORTED_DOCS_LANGUAGES,
} from "../../../FeatureSet/Docs/Utils/I18n";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import mountVendorAssets, {
  IMMUTABLE_CACHE_CONTROL,
} from "Common/Server/Utils/VendorAssets";
import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import fs from "fs";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import path from "path";

/*
 * PERSIAN DOCS IN ONEUPTIME'S OWN FONT, through the docs' real routes and
 * views.
 *
 * The docs have a Persian translation, and Inter has no Arabic-script
 * letters. The product's own pages draw them in Vazirmatn, from one file at
 * /oneuptime-assets (Common/Server/Views/Partials/ArabicScriptFontFace.ejs,
 * #12653), but the docs never declared it, so a Persian docs page drew its
 * words in whatever font the reader's system had. A Persian page now includes
 * the same partial after Inter's faces: it draws them in the same font, from
 * the same address, and a reader who goes from the docs to a status page or
 * the Dashboard downloads it once.
 *
 * Only a right-to-left page declares it. Every docs page's header has a
 * language menu that names Persian in its own letters, and Chromium
 * downloads the face for a menu's options even while the menu is closed: an
 * English page that declared it downloaded the 46 KB font for that one word
 * (measured in Chromium, December 2026).
 */

jest.mock("../../../FeatureSet/Docs/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(__dirname, "../../../FeatureSet/Docs");

  return {
    ContentPath: nodePath.join(root, "Content"),
    StaticPath: nodePath.join(root, "Static"),
    ViewsPath: nodePath.join(root, "Views"),
  };
});

const PACKAGES: string = path.resolve(__dirname, "../../../..");
const DOCS_ROOT: string = path.join(PACKAGES, "App", "FeatureSet", "Docs");

// The one Vazirmatn, and where every service serves it (Utils/VendorAssets.ts).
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
const INTER_URL_PREFIX: string = "/oneuptime-assets/fonts/inter/";
const ARABIC_FACE_PARTIAL: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Views",
  "Partials",
  "ArabicScriptFontFace.ejs",
);

const PAGE_PATH: string = "introduction/getting-started";
const LOCALE_FILE: string = path.join(DOCS_ROOT, "Locales", "fa.json");

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  // As every service of the App mounts it (Common/Server/Utils/StartServer.ts).
  mountVendorAssets(app);
  await DocsFeatureSet.init();
  server = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
}, 120_000);

afterAll(async () => {
  if (!server) {
    return;
  }

  // fetch keeps its connections open for reuse; close them with the server.
  server.closeAllConnections();
  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.close((error?: Error) => {
        return error ? reject(error) : resolve();
      });
    },
  );
});

interface Page {
  status: number;
  html: string;
}

const readPage: (address: string) => Promise<Page> = async (
  address: string,
): Promise<Page> => {
  const response: globalThis.Response = await fetch(`${origin}${address}`);

  return { status: response.status, html: await response.text() };
};

// Every @font-face of a page, as its body text, in the order it declares them.
const fontFaces: (html: string) => Array<string> = (
  html: string,
): Array<string> => {
  return Array.from(
    html.matchAll(/@font-face\s*\{([^}]*)\}/g),
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
};

// CSS with each run of white space as one space.
const folded: (css: string) => string = (css: string): string => {
  return css.replace(/\s+/g, " ").trim();
};

const indexesOf: (faces: Array<string>, urlPrefix: string) => Array<number> = (
  faces: Array<string>,
  urlPrefix: string,
): Array<number> => {
  return faces
    .map((face: string, index: number): number => {
      return face.includes(`url('${urlPrefix}`) ? index : -1;
    })
    .filter((index: number): boolean => {
      return index >= 0;
    });
};

type CodePointRange = [number, number];

// Arabic-script letters and marks: the blocks a font has to draw them from.
const ARABIC_SCRIPT_BLOCKS: Array<CodePointRange> = [
  [0x0600, 0x06ff],
  [0x0750, 0x077f],
  [0x0870, 0x089f],
  [0x08a0, 0x08ff],
  [0xfb50, 0xfdff],
  [0xfe70, 0xfefc],
];

const isIn: (codePoint: number, ranges: Array<CodePointRange>) => boolean = (
  codePoint: number,
  ranges: Array<CodePointRange>,
): boolean => {
  return ranges.some((range: CodePointRange): boolean => {
    return codePoint >= range[0] && codePoint <= range[1];
  });
};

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

// Every file under a directory.
const filesUnder: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return filesUnder(full);
      }

      return entry.isFile() ? [full] : [];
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

const fontFile: () => string = (): string => {
  const files: Array<string> = fs.readdirSync(FONT_DIRECTORY);

  expect(files).toHaveLength(1);

  return files[0]!;
};

const RIGHT_TO_LEFT: Array<DocsLanguage> = SUPPORTED_DOCS_LANGUAGES.filter(
  (language: DocsLanguage): boolean => {
    return language.direction === "rtl";
  },
);
const LEFT_TO_RIGHT: Array<DocsLanguage> = SUPPORTED_DOCS_LANGUAGES.filter(
  (language: DocsLanguage): boolean => {
    return language.direction === "ltr";
  },
);

describe("Persian docs in OneUptime's own font", () => {
  it("the docs' right-to-left language is Persian, and the others are written left to right", () => {
    expect(
      RIGHT_TO_LEFT.map((language: DocsLanguage): string => {
        return language.code;
      }),
    ).toEqual(["fa"]);
    expect(LEFT_TO_RIGHT.length).toBeGreaterThan(10);
  });

  it.each([
    ["a page", `/docs/fa/${PAGE_PATH}`, 200],
    ["the not-found page", "/docs/fa/no-such-page", 404],
  ])(
    "a Persian docs page (%s) declares Vazirmatn once, from the address every part of the product names, after Inter's faces",
    async (_name: string, address: string, status: number) => {
      const page: Page = await readPage(address);

      expect(page.status).toBe(status);
      expect(page.html).toMatch(/<html lang="fa" dir="rtl"/);

      const faces: Array<string> = fontFaces(page.html);
      const arabic: Array<number> = indexesOf(faces, FONT_URL_PREFIX);
      const inter: Array<number> = indexesOf(faces, INTER_URL_PREFIX);

      expect(arabic).toHaveLength(1);
      expect(inter.length).toBeGreaterThan(5);
      // Of two faces that could draw a letter, the one declared last is tried first.
      expect(arabic[0]!).toBeGreaterThan(Math.max(...inter));

      const face: string = faces[arabic[0]!]!;
      const url: string = `${FONT_URL_PREFIX}${fontFile()}`;

      // A face of Inter, so the docs' font list, which names Inter, draws Persian in it.
      expect(face).toMatch(/font-family:\s*'Inter';/);
      expect(
        Array.from(
          face.matchAll(/url\('([^']+)'\)/g),
          (match: RegExpMatchArray): string => {
            return match[1]!;
          },
        ),
      ).toEqual([url, url]);
      // The shared partial's face, not a copy of it (the page sends it with its spaces folded).
      expect(
        fontFaces(fs.readFileSync(ARABIC_FACE_PARTIAL, "utf8")).map(folded),
      ).toEqual([folded(face)]);
    },
  );

  it.each(
    LEFT_TO_RIGHT.map((language: DocsLanguage): string => {
      return language.code;
    }),
  )(
    "a %s docs page declares no Arabic-script face, though its language menu names Persian in its own letters",
    async (code: string) => {
      const page: Page = await readPage(`/docs/${code}/${PAGE_PATH}`);

      expect(page.status).toBe(200);
      // The word Chromium would download the font for.
      expect(page.html).toMatch(/<option value="fa"[^>]*>فارسی<\/option>/);
      expect(page.html).not.toContain(FONT_URL_PREFIX);
      expect(page.html).not.toMatch(/vazirmatn/i);
    },
  );

  it("the docs' server sends the font at that address, kept a year", async () => {
    const file: string = fontFile();
    const response: globalThis.Response = await fetch(
      `${origin}${FONT_URL_PREFIX}${file}`,
    );
    const body: Buffer = Buffer.from(await response.arrayBuffer());

    expect(response.status).toBe(200);
    expect(response.headers.get("content-type")).toBe("font/woff2");
    expect(response.headers.get("cache-control")).toBe(IMMUTABLE_CACHE_CONTROL);
    expect(body.equals(fs.readFileSync(path.join(FONT_DIRECTORY, file)))).toBe(
      true,
    );
  });

  it("the face draws every Arabic-script letter the Persian docs write", () => {
    const ranges: Array<CodePointRange> = parseUnicodeRange(
      fontFaces(fs.readFileSync(ARABIC_FACE_PARTIAL, "utf8"))[0] || "",
    );
    const texts: Array<{ file: string; text: string }> = [
      ...filesUnder(path.join(DOCS_ROOT, "Content", "fa")).map(
        (file: string) => {
          return { file, text: fs.readFileSync(file, "utf8") };
        },
      ),
      ...leaves(JSON.parse(fs.readFileSync(LOCALE_FILE, "utf8"))).map(
        (text: string) => {
          return { file: LOCALE_FILE, text };
        },
      ),
    ];
    const uncovered: Set<string> = new Set<string>();
    let letters: number = 0;

    for (const { file, text } of texts) {
      for (const character of text) {
        const codePoint: number = character.codePointAt(0)!;

        if (!isIn(codePoint, ARABIC_SCRIPT_BLOCKS)) {
          continue;
        }

        letters++;

        if (!isIn(codePoint, ranges)) {
          uncovered.add(
            `U+${codePoint.toString(16).toUpperCase()} in ${path.relative(DOCS_ROOT, file)}`,
          );
        }
      }
    }

    expect(ranges.length).toBeGreaterThan(0);
    expect(letters).toBeGreaterThan(1_000_000);
    expect([...uncovered]).toEqual([]);
  });
});
