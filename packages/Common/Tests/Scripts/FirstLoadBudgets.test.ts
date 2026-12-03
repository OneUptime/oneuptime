import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";

/*
 * What a public page loads before it can draw, held to a budget
 * (Common/Scripts/first-load-budgets.js) - its <head> as well as its
 * scripts (#12407). Every page's <head> loaded Tailwind's runtime, which the
 * browser waited for and then ran, and the budgets never counted; each now
 * links the stylesheet its frontend's build compiled in its place, and the
 * budget counts it, naming the runtime it stands in for. A frontend whose
 * build wrote none is counted with the runtime, as its pages load it then.
 */

interface HeadAsset {
  name: string;
  bytes: number;
}

interface Head {
  assets: Array<HeadAsset>;
  inPlaceOf: HeadAsset | null;
}

interface Page {
  frontend: string;
  page: string;
  route: string;
  ceiling: number;
}

interface Measured extends Page {
  outputs: Array<string>;
  head: Head;
  scriptBytes: number;
  headBytes: number;
  bytes: number;
  over: boolean;
  headroom: number;
}

interface LanguageCores {
  frontend: string;
  locales: string;
  fallbackLanguage: string;
  ceiling: number;
}

interface MeasuredLanguageCores extends LanguageCores {
  languages: Array<{ language: string; file: string; bytes: number }>;
  over: boolean;
  headroom: number;
  nearCeiling: boolean;
}

interface FirstLoadBudgetsModule {
  GZIP_LEVEL: number;
  LANGUAGE_CORES: Array<LanguageCores>;
  WARNING_HEADROOM_SHARE: number;
  PAGES: Array<Page>;
  TAILWIND_RUNTIME_FILES: Array<string>;
  measureLanguageCores: (
    metafile: unknown,
    cores: LanguageCores,
    readOutput: (file: string) => Buffer,
  ) => MeasuredLanguageCores;
  describeLanguageCores: (result: MeasuredLanguageCores) => string;
  report: (
    results: Array<Measured>,
    copies?: Array<unknown>,
    cores?: Array<MeasuredLanguageCores>,
  ) => { lines: Array<string>; failed: boolean };
  headAssets: (
    builtFiles: Array<string>,
    readBuilt: (name: string) => Buffer,
    readRuntime?: (file: string) => Buffer,
  ) => Head;
  measurePage: (
    metafile: unknown,
    page: Page,
    readOutput: (file: string) => Buffer,
    head?: Head,
  ) => Measured;
  describe: (result: Measured) => string;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const Budgets: FirstLoadBudgetsModule = require(
  path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
) as FirstLoadBudgetsModule;

const gzipped: (contents: Buffer) => number = (contents: Buffer): number => {
  return zlib.gzipSync(contents, { level: Budgets.GZIP_LEVEL }).length;
};

const STYLESHEET: Buffer = Buffer.from(
  ".ml-3{margin-inline-start:0.75rem}".repeat(200),
);
const RUNTIME: Buffer = Buffer.from("var tailwind={};".repeat(5000));
const READING_DIRECTION: Buffer = Buffer.from("ltr();rtl();".repeat(300));

const readRuntime: (file: string) => Buffer = (file: string): Buffer => {
  return file.endsWith("tailwind-3.4.5.js") ? RUNTIME : READING_DIRECTION;
};

const readBuilt: (name: string) => Buffer = (name: string): Buffer => {
  if (name.endsWith(".css")) {
    return STYLESHEET;
  }

  throw new Error(`Only the stylesheet is read: ${name}`);
};

describe("a page's <head>", () => {
  test("is the stylesheet its frontend's build wrote, in place of Tailwind's runtime", () => {
    expect(
      Budgets.headAssets(
        [
          "Index.js",
          "chunk-ABCDEF12.js",
          "tailwind-0123456789AB.css",
          "build.json",
        ],
        readBuilt,
        readRuntime,
      ),
    ).toEqual({
      assets: [
        { name: "tailwind-0123456789AB.css", bytes: gzipped(STYLESHEET) },
      ],
      inPlaceOf: {
        name: "Tailwind's runtime",
        bytes: gzipped(RUNTIME) + gzipped(READING_DIRECTION),
      },
    });
  });

  test.each([
    ["none", ["Index.js", "chunk-ABCDEF12.js"]],
    ["two", ["tailwind-0123456789AB.css", "tailwind-BA9876543210.css"]],
    [
      "only names no build writes",
      ["tailwind.css", "tailwind-0123456789ab.css"],
    ],
  ])(
    "is Tailwind's runtime where the build wrote %s, as the page then loads it",
    (_name: string, builtFiles: Array<string>) => {
      expect(Budgets.headAssets(builtFiles, readBuilt, readRuntime)).toEqual({
        assets: [
          { name: "tailwind-3.4.5.js", bytes: gzipped(RUNTIME) },
          {
            name: "tailwind-reading-direction.js",
            bytes: gzipped(READING_DIRECTION),
          },
        ],
        inPlaceOf: null,
      });
    },
  );

  test("the runtime is measured from the files the build copies beside every frontend", () => {
    expect(
      Budgets.TAILWIND_RUNTIME_FILES.map((file: string): string => {
        return path.relative(path.resolve(__dirname, "..", ".."), file);
      }),
    ).toEqual([
      path.join("Server", "Static", "Vendor", "tailwind", "tailwind-3.4.5.js"),
      path.join("UI", "Styles", "TailwindReadingDirection.js"),
    ]);

    for (const file of Budgets.TAILWIND_RUNTIME_FILES) {
      expect(fs.existsSync(file)).toBe(true);
    }

    // The real one: what every page's <head> loaded until #12407.
    const runtime: Head = Budgets.headAssets([], readBuilt);

    expect(runtime.assets[0]!.bytes).toBeGreaterThan(120 * 1024);
  });
});

describe("a page's first load", () => {
  // An entry that imports a chunk statically and one lazily, and the page's route.
  const METAFILE: unknown = {
    outputs: {
      "public/dist/Index.js": {
        entryPoint: "src/Index.tsx",
        imports: [
          { path: "public/dist/chunk-SHARED12.js", kind: "import-statement" },
          { path: "public/dist/chunk-LAZY1234.js", kind: "dynamic-import" },
        ],
        inputs: { "src/Index.tsx": { bytesInOutput: 4000 } },
      },
      "public/dist/chunk-SHARED12.js": {
        imports: [],
        inputs: { "node_modules/react/index.js": { bytesInOutput: 9000 } },
      },
      "public/dist/chunk-LAZY1234.js": { imports: [], inputs: {} },
      "public/dist/Login.js": {
        entryPoint: "src/Pages/Login.tsx",
        imports: [],
        inputs: { "src/Pages/Login.tsx": { bytesInOutput: 2000 } },
      },
    },
  };

  const SCRIPTS: Record<string, Buffer> = {
    "public/dist/Index.js": Buffer.from("entry();".repeat(400)),
    "public/dist/chunk-SHARED12.js": Buffer.from("react();".repeat(900)),
    "public/dist/chunk-LAZY1234.js": Buffer.from("lazy();".repeat(9000)),
    "public/dist/Login.js": Buffer.from("login();".repeat(200)),
  };

  const readOutput: (file: string) => Buffer = (file: string): Buffer => {
    return SCRIPTS[file]!;
  };

  const scriptBytes: number =
    gzipped(SCRIPTS["public/dist/Index.js"]!) +
    gzipped(SCRIPTS["public/dist/chunk-SHARED12.js"]!) +
    gzipped(SCRIPTS["public/dist/Login.js"]!);

  const pageWithCeiling: (ceiling: number) => Page = (
    ceiling: number,
  ): Page => {
    return {
      frontend: "Accounts",
      page: "sign-in (/accounts/login)",
      route: "src/Pages/Login.tsx",
      ceiling: ceiling,
    };
  };

  const stylesheetHead: Head = Budgets.headAssets(
    ["tailwind-0123456789AB.css"],
    readBuilt,
    readRuntime,
  );

  test("is its scripts and its <head>, gzipped, held to its ceiling together", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      readOutput,
      stylesheetHead,
    );

    expect(measured.outputs).toEqual([
      "public/dist/Index.js",
      "public/dist/Login.js",
      "public/dist/chunk-SHARED12.js",
    ]);
    expect(measured.scriptBytes).toBe(scriptBytes);
    expect(measured.headBytes).toBe(gzipped(STYLESHEET));
    expect(measured.bytes).toBe(scriptBytes + gzipped(STYLESHEET));

    // Its <head> alone can take it over.
    const tight: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(scriptBytes + gzipped(STYLESHEET) - 1),
      readOutput,
      stylesheetHead,
    );

    expect(tight.over).toBe(true);
    expect(tight.headroom).toBe(-1);
  });

  test("is its scripts alone where no <head> is given", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      readOutput,
    );

    expect(measured.bytes).toBe(scriptBytes);
    expect(measured.headBytes).toBe(0);
    expect(Budgets.describe(measured)).not.toContain("<head>");
  });

  test("says what its <head> loads, and the runtime the stylesheet stands in for", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      readOutput,
      {
        assets: [{ name: "tailwind-0123456789AB.css", bytes: 19006 }],
        inPlaceOf: { name: "Tailwind's runtime", bytes: 135919 },
      },
    );

    expect(Budgets.describe(measured)).toContain(
      ` gzipped in 3 files and its <head>'s tailwind-0123456789AB.css (18.6 KiB, in place of Tailwind's runtime's 132.7 KiB), ceiling 1024.0 KiB, `,
    );
  });

  test("says so where its frontend's build wrote no stylesheet", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      readOutput,
      Budgets.headAssets([], readBuilt, readRuntime),
    );

    expect(Budgets.describe(measured)).toContain(
      "and its <head>'s tailwind-3.4.5.js and tailwind-reading-direction.js (",
    );
    expect(Budgets.describe(measured)).toContain(
      ": its frontend's build wrote no Tailwind stylesheet), ceiling",
    );
  });
});

/*
 * What a reader of a language but English loads of its words before the
 * Dashboard's first render: the language's core, which a production build
 * ships apart from the words only an area draws (#12408).
 */
describe("a frontend's languages", () => {
  // Three languages' chunks, English's, a language's shard and another frontend's de.ts.
  const METAFILE: unknown = {
    outputs: {
      "public/dist/Index.js": { entryPoint: "src/Index.tsx", inputs: {} },
      "public/dist/en-AAAAAAAA.js": {
        entryPoint: "src/Locales/en.json",
        inputs: {},
      },
      "public/dist/de-BBBBBBBB.js": {
        entryPoint: "src/Locales/de.json",
        inputs: {},
      },
      "public/dist/fa-CCCCCCCC.js": {
        entryPoint: "src/Locales/fa.json",
        inputs: {},
      },
      "public/dist/zh-CN-DDDDDDDD.js": {
        entryPoint: "src/Locales/zh-CN.json",
        inputs: {},
      },
      "public/dist/de.LogsRoutes-EEEEEEEE.js": {
        entryPoint: "oneuptime-locale-shard:de.LogsRoutes.json",
        inputs: {},
      },
      "public/dist/de-FFFFFFFF.js": {
        entryPoint: "src/Pages/Ceph/DocumentationTranslations/de.ts",
        inputs: {},
      },
      "public/dist/de-GGGGGGGG.js": {
        entryPoint: "src/Locales/Nested/de.json",
        inputs: {},
      },
    },
  };

  const SCRIPTS: Record<string, Buffer> = {
    "public/dist/de-BBBBBBBB.js": Buffer.from(
      Array.from({ length: 3000 }, (_: unknown, index: number): string => {
        return `"Satz ${index}":"Wort ${index * 7}",`;
      }).join(""),
    ),
    "public/dist/fa-CCCCCCCC.js": Buffer.from(
      Array.from({ length: 6000 }, (_: unknown, index: number): string => {
        return `"جمله ${index}":"کلمه ${index * 13}",`;
      }).join(""),
    ),
    "public/dist/zh-CN-DDDDDDDD.js": Buffer.from("短句。".repeat(50)),
  };

  const readOutput: (file: string) => Buffer = (file: string): Buffer => {
    const script: Buffer | undefined = SCRIPTS[file];

    if (!script) {
      throw new Error(`Only a language's core is read: ${file}`);
    }

    return script;
  };

  const cores: (ceiling: number) => LanguageCores = (
    ceiling: number,
  ): LanguageCores => {
    return {
      frontend: "Dashboard",
      locales: "src/Locales",
      fallbackLanguage: "en",
      ceiling,
    };
  };

  const faBytes: number = gzipped(SCRIPTS["public/dist/fa-CCCCCCCC.js"]!);

  test("are each language's chunk but the fallback's, gzipped, heaviest first", () => {
    const measured: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(1024 * 1024),
      readOutput,
    );

    expect(measured.languages).toEqual([
      {
        language: "fa",
        file: "public/dist/fa-CCCCCCCC.js",
        bytes: faBytes,
      },
      {
        language: "de",
        file: "public/dist/de-BBBBBBBB.js",
        bytes: gzipped(SCRIPTS["public/dist/de-BBBBBBBB.js"]!),
      },
      {
        language: "zh-CN",
        file: "public/dist/zh-CN-DDDDDDDD.js",
        bytes: gzipped(SCRIPTS["public/dist/zh-CN-DDDDDDDD.js"]!),
      },
    ]);
    expect(measured.over).toBe(false);
    expect(measured.headroom).toBe(1024 * 1024 - faBytes);
  });

  test("are held to their ceiling by the heaviest", () => {
    const at: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes),
      readOutput,
    );

    expect(at.over).toBe(false);
    expect(at.headroom).toBe(0);
    expect(at.nearCeiling).toBe(true);

    const over: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes - 1),
      readOutput,
    );

    expect(over.over).toBe(true);
    expect(over.headroom).toBe(-1);
    expect(Budgets.describeLanguageCores(over)).toContain(
      ` - OVER: fa by 0.0 KiB.\n  A language's core holds each sentence`,
    );

    const { failed, lines } = Budgets.report([], [], [over]);

    expect(failed).toBe(true);
    expect(lines[0]).toBe(Budgets.describeLanguageCores(over));
  });

  test("say how much each loads, and warn close to the ceiling", () => {
    const roomy: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(2 * faBytes),
      readOutput,
    );
    const lightest: number = gzipped(SCRIPTS["public/dist/zh-CN-DDDDDDDD.js"]!);
    const kib: (bytes: number) => string = (bytes: number): string => {
      return `${(bytes / 1024).toFixed(1)} KiB`;
    };

    expect(Budgets.describeLanguageCores(roomy)).toBe(
      `Dashboard's 3 languages but en load ${kib(lightest)} (zh-CN) to ${kib(faBytes)} (fa) of their words gzipped before the first render, ceiling ${kib(2 * faBytes)}, ${kib(faBytes)} under it`,
    );
    expect(Budgets.report([], [], [roomy])).toEqual({
      lines: [Budgets.describeLanguageCores(roomy)],
      failed: false,
    });

    const close: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes + 1),
      readOutput,
    );
    const { lines, failed } = Budgets.report([], [], [close]);

    expect(failed).toBe(false);
    expect(lines).toHaveLength(2);
    expect(lines[1]).toMatch(
      /^::warning title=First-load budget::Dashboard's heaviest language, fa, is 0\.0 KiB under its ceiling/,
    );
    expect(lines[1]).toContain("less than 1%25 of it");
  });

  test("fail the run where the frontend built none, as its locales have moved", () => {
    expect(() => {
      Budgets.measureLanguageCores(
        METAFILE,
        { ...cores(1024 * 1024), locales: "src/Languages" },
        readOutput,
      );
    }).toThrow(
      "Dashboard built no language from src/Languages: have its locales moved? Update LANGUAGE_CORES in first-load-budgets.js.",
    );
  });

  test("are the Dashboard's, its ceiling dated", () => {
    expect(Budgets.LANGUAGE_CORES).toEqual([
      {
        frontend: "Dashboard",
        locales: "src/Locales",
        fallbackLanguage: "en",
        ceiling: 1110 * 1024,
      },
    ]);

    const source: string = fs.readFileSync(
      path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
      "utf8",
    );

    expect(source).toMatch(
      /\/\/ 2026-12-03: 827,760 \(Norwegian\) to 1,113,777 bytes \(Persian\)/,
    );
  });
});

describe("the pages' ceilings", () => {
  test("each says beside it when its <head> was first counted", () => {
    const source: string = fs.readFileSync(
      path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
      "utf8",
    );

    expect(Budgets.PAGES).toHaveLength(4);
    expect(
      source.match(/\/\/ 2026-12-03: its <head> counted too \(headAssets\)/g),
    ).toHaveLength(Budgets.PAGES.length);
  });
});
