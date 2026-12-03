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

interface FirstLoadBudgetsModule {
  GZIP_LEVEL: number;
  PAGES: Array<Page>;
  TAILWIND_RUNTIME_FILES: Array<string>;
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
