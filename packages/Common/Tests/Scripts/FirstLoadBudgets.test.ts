import { describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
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
 *
 * Each file is counted as a browser is sent it (#12520): the brotli the
 * build wrote beside it, which every browser takes over https and the
 * ceilings hold, and the gzip one takes over plain http, where the budget
 * counted every file at the ingress's gzip level 5, which since #12392 no
 * browser is sent for a file the build compressed.
 *
 * The Dashboard and the Admin Dashboard are held to budgets too (#12415):
 * a project's home and its monitors, and the pages /admin lands on, Users
 * and OneUptime Health, each a file of its own since 18.5.0, where the
 * Admin Dashboard's entry drew every page before. A page its frontend's
 * entry draws has no route of its own, and is the entry and what it
 * imports statically: none today, as a project's home was until it became
 * a file of its own (#22229). Each page's line says how much of it the
 * entry is, the one file every page of its frontend waits for.
 */

interface HeadAsset {
  name: string;
  bytes: number;
  gzipBytes: number;
}

// What a browser is sent for a file: over https, and over plain http.
interface Sent {
  brotli: number;
  gzip: number;
}

interface Head {
  assets: Array<HeadAsset>;
  inPlaceOf: HeadAsset | null;
}

interface Page {
  frontend: string;
  page: string;
  /*
   * Left out for a page its frontend's entry draws (#12415); a list,
   * outermost first, for a page a route of another page loads (#12633).
   */
  route?: string | Array<string> | undefined;
  ceiling: number;
  // The modules its first load leaves out, by their paths from packages/ (#12645).
  leavesOut?: Array<string> | undefined;
  // Its ceiling where its frontend's build is the Enterprise Edition's (#13475).
  enterpriseCeiling?: number | undefined;
}

interface Measured extends Page {
  outputs: Array<string>;
  // The entry, by its file's name, as a browser is sent it.
  entry: HeadAsset;
  head: Head;
  scriptBytes: number;
  headBytes: number;
  bytes: number;
  gzipBytes: number;
  over: boolean;
  headroom: number;
  // What its first load carries of the modules it leaves out.
  leftOutLoaded: Array<string>;
}

interface LanguageCores {
  frontend: string;
  locales: string;
  fallbackLanguage: string;
  ceiling: number;
  enterpriseCeiling?: number | undefined;
}

interface MeasuredLanguageCores extends LanguageCores {
  languages: Array<{
    language: string;
    file: string;
    bytes: number;
    gzipBytes: number;
  }>;
  over: boolean;
  headroom: number;
  nearCeiling: boolean;
}

interface FirstLoadBudgetsModule {
  ENTERPRISE_FRONTENDS: Array<string>;
  FRONTENDS: Array<string>;
  INGRESS_GZIP_LEVEL: number;
  INGRESS_GZIP_MIN_BYTES: number;
  LANGUAGE_CORES: Array<LanguageCores>;
  WARNING_HEADROOM_SHARE: number;
  PAGES: Array<Page>;
  TAILWIND_RUNTIME_FOLDER: string;
  TAILWIND_RUNTIME_NAMES: Array<string>;
  sentBytes: (
    contents: Buffer,
    encodedBytes?: (encoding: string) => number | null,
  ) => Sent;
  readSent: (filePath: string) => Sent;
  measureLanguageCores: (
    metafile: unknown,
    cores: LanguageCores,
    sentOf: (file: string) => Sent,
  ) => MeasuredLanguageCores;
  describeLanguageCores: (result: MeasuredLanguageCores) => string;
  report: (
    results: Array<Measured>,
    copies?: Array<unknown>,
    cores?: Array<MeasuredLanguageCores>,
  ) => { lines: Array<string>; failed: boolean };
  headAssets: (
    builtFiles: Array<string>,
    sentOfBuilt: (name: string) => Sent,
    sentOfRuntime: (name: string) => Sent,
  ) => Head;
  measurePage: (
    metafile: unknown,
    page: Page,
    sentOf: (file: string) => Sent,
    head?: Head,
  ) => Measured;
  describe: (result: Measured) => string;
  isEnterpriseBuild: (
    metafile: { inputs: Record<string, unknown> },
    folder: string,
    enterpriseFolder?: string,
  ) => boolean;
  asEnterpriseEdition: <Budget extends Page | LanguageCores>(
    budget: Budget,
  ) => Budget;
  frontendsToBuild: (edition: string) => Array<string>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const Budgets: FirstLoadBudgetsModule = require(
  path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
) as FirstLoadBudgetsModule;

interface PrecompressModule {
  MINIMUM_BYTES: number;
  precompressFile: (
    filePath: string,
  ) => Promise<{ bytes: number; br?: number; gzip?: number }>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const Precompress: PrecompressModule = require(
  path.resolve(__dirname, "..", "..", "UI", "esbuild-precompress.js"),
) as PrecompressModule;

/*
 * A file as the build ships it (Common/UI/esbuild-precompress.js, #12392):
 * its brotli, which a browser is sent over https, and its gzip at level 9,
 * sent over plain http.
 */
const shipped: (contents: Buffer) => Sent = (contents: Buffer): Sent => {
  return {
    brotli: zlib.brotliCompressSync(contents).length,
    gzip: zlib.gzipSync(contents, { level: 9 }).length,
  };
};

// As the ingress sends a file the build compressed neither way: gzip level 5.
const throughTheIngress: (contents: Buffer) => number = (
  contents: Buffer,
): number => {
  return zlib.gzipSync(contents, { level: Budgets.INGRESS_GZIP_LEVEL }).length;
};

const STYLESHEET: Buffer = Buffer.from(
  ".ml-3{margin-inline-start:0.75rem}".repeat(200),
);
const RUNTIME: Buffer = Buffer.from("var tailwind={};".repeat(5000));
const READING_DIRECTION: Buffer = Buffer.from("ltr();rtl();".repeat(300));

const sentOfRuntime: (name: string) => Sent = (name: string): Sent => {
  if (name === "tailwind-3.4.5.js") {
    return shipped(RUNTIME);
  }

  if (name === "tailwind-reading-direction.js") {
    return shipped(READING_DIRECTION);
  }

  throw new Error(`Not a name the pages ask Tailwind's runtime by: ${name}`);
};

const sentOfBuilt: (name: string) => Sent = (name: string): Sent => {
  if (name.endsWith(".css")) {
    return shipped(STYLESHEET);
  }

  throw new Error(`Only the stylesheet is read: ${name}`);
};

const RUNTIME_SENT: Sent = {
  brotli: shipped(RUNTIME).brotli + shipped(READING_DIRECTION).brotli,
  gzip: shipped(RUNTIME).gzip + shipped(READING_DIRECTION).gzip,
};

// The last note beside a ceiling, where a change added to the page: what it measured, why, and how far the ceiling was raised.
const RAISED_SINCE: RegExp =
  /(?:^|\n)\s*\/\/ \d{4}-\d{2}-\d{2}: ([\d,]+) bytes \([\d.]+ KiB\)[^\n]*\(#\d+\)[^\n]* The ceiling raised to about 2% above it\.$/;

describe("what a browser is sent for a file (#12520)", () => {
  const SCRIPT: Buffer = Buffer.from("render(page);".repeat(400));

  test("over https, the brotli the build wrote beside it; over plain http, its gzip", () => {
    expect(
      Budgets.sentBytes(SCRIPT, (encoding: string): number | null => {
        return encoding === "br" ? 210 : encoding === "gzip" ? 260 : null;
      }),
    ).toEqual({ brotli: 210, gzip: 260 });
  });

  test("a gzip the build wrote alone is sent over https too, as the App sends what the browser takes", () => {
    expect(
      Budgets.sentBytes(SCRIPT, (encoding: string): number | null => {
        return encoding === "gzip" ? 260 : null;
      }),
    ).toEqual({ brotli: 260, gzip: 260 });
  });

  test("a file the build wrote neither for goes through the ingress: gzip level 5 from 1,000 bytes on, as it is under that", () => {
    expect(Budgets.INGRESS_GZIP_LEVEL).toBe(5);
    expect(Budgets.INGRESS_GZIP_MIN_BYTES).toBe(1000);

    const atTheLeast: Buffer = SCRIPT.subarray(0, 1000);

    expect(Budgets.sentBytes(atTheLeast)).toEqual({
      brotli: throughTheIngress(atTheLeast),
      gzip: throughTheIngress(atTheLeast),
    });
    expect(Budgets.sentBytes(SCRIPT.subarray(0, 999))).toEqual({
      brotli: 999,
      gzip: 999,
    });
  });

  test("is read from what the build wrote beside the file, and not from an encoding older than it", async () => {
    const folder: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-first-load-sent-"),
    );

    try {
      const file: string = path.join(folder, "chunk-ABCDEF12.js");
      fs.writeFileSync(file, SCRIPT);

      // As the production build compresses it.
      const written: { br?: number; gzip?: number } =
        await Precompress.precompressFile(file);

      expect(written.br).toBeLessThan(written.gzip!);
      expect(Budgets.readSent(file)).toEqual({
        brotli: written.br,
        gzip: written.gzip,
      });

      // A brotli older than its file is not sent: the gzip is, over https too.
      const older: Date = new Date(fs.statSync(file).mtimeMs - 60 * 1000);
      fs.utimesSync(`${file}.br`, older, older);

      expect(Budgets.readSent(file)).toEqual({
        brotli: written.gzip,
        gzip: written.gzip,
      });

      // Neither: the file as the ingress sends it.
      fs.rmSync(`${file}.br`);
      fs.rmSync(`${file}.gz`);

      expect(Budgets.readSent(file)).toEqual({
        brotli: throughTheIngress(SCRIPT),
        gzip: throughTheIngress(SCRIPT),
      });

      /*
       * One under the build's least length gets no encoding: the ingress
       * gzips it, from its own least length on.
       */
      const smallContents: Buffer = SCRIPT.subarray(
        0,
        Precompress.MINIMUM_BYTES - 1,
      );
      const small: string = path.join(folder, "chunk-SMALL123.js");
      fs.writeFileSync(small, smallContents);
      await Precompress.precompressFile(small);

      expect(fs.existsSync(`${small}.br`)).toBe(false);
      expect(fs.existsSync(`${small}.gz`)).toBe(false);
      expect(smallContents.length).toBeGreaterThanOrEqual(
        Budgets.INGRESS_GZIP_MIN_BYTES,
      );
      expect(Budgets.readSent(small)).toEqual({
        brotli: throughTheIngress(smallContents),
        gzip: throughTheIngress(smallContents),
      });
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });
});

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
        sentOfBuilt,
        sentOfRuntime,
      ),
    ).toEqual({
      assets: [
        {
          name: "tailwind-0123456789AB.css",
          bytes: shipped(STYLESHEET).brotli,
          gzipBytes: shipped(STYLESHEET).gzip,
        },
      ],
      inPlaceOf: {
        name: "Tailwind's runtime",
        bytes: RUNTIME_SENT.brotli,
        gzipBytes: RUNTIME_SENT.gzip,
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
      expect(
        Budgets.headAssets(builtFiles, sentOfBuilt, sentOfRuntime),
      ).toEqual({
        assets: [
          {
            name: "tailwind-3.4.5.js",
            bytes: shipped(RUNTIME).brotli,
            gzipBytes: shipped(RUNTIME).gzip,
          },
          {
            name: "tailwind-reading-direction.js",
            bytes: shipped(READING_DIRECTION).brotli,
            gzipBytes: shipped(READING_DIRECTION).gzip,
          },
        ],
        inPlaceOf: null,
      });
    },
  );

  test("the runtime is measured from the copies the build writes into every frontend, by the names its pages ask for", () => {
    /*
     * Where the build copies them (tailwindAssetPaths), asked of
     * esbuild-config.js in a process of its own: it loads esbuild, which
     * this suite's environment cannot.
     */
    const frontend: string = path.resolve(os.tmpdir(), "SomeFrontend");
    const config: string = path.resolve(
      __dirname,
      "..",
      "..",
      "UI",
      "esbuild-config.js",
    );
    const copies: Array<string> = JSON.parse(
      childProcess.execFileSync(
        process.execPath,
        [
          "-e",
          `const c = require(${JSON.stringify(config)}); process.stdout.write(JSON.stringify(c.tailwindAssetPaths(${JSON.stringify(path.join(frontend, "public", "dist"))})));`,
        ],
        { encoding: "utf8" },
      ),
    ) as Array<string>;

    expect(copies).toEqual(
      Budgets.TAILWIND_RUNTIME_NAMES.map((name: string): string => {
        return path.join(frontend, Budgets.TAILWIND_RUNTIME_FOLDER, name);
      }),
    );
    expect(Budgets.TAILWIND_RUNTIME_NAMES).toEqual([
      "tailwind-3.4.5.js",
      "tailwind-reading-direction.js",
    ]);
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

  const sentOf: (file: string) => Sent = (file: string): Sent => {
    return shipped(SCRIPTS[file]!);
  };

  const FIRST_LOAD: Array<string> = [
    "public/dist/Index.js",
    "public/dist/chunk-SHARED12.js",
    "public/dist/Login.js",
  ];
  const scriptBytes: number = FIRST_LOAD.reduce(
    (sum: number, file: string): number => {
      return sum + shipped(SCRIPTS[file]!).brotli;
    },
    0,
  );
  const scriptGzipBytes: number = FIRST_LOAD.reduce(
    (sum: number, file: string): number => {
      return sum + shipped(SCRIPTS[file]!).gzip;
    },
    0,
  );
  const stylesheetBytes: number = shipped(STYLESHEET).brotli;
  const entrySent: Sent = shipped(SCRIPTS["public/dist/Index.js"]!);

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
    sentOfBuilt,
    sentOfRuntime,
  );

  test("is its scripts and its <head> as a browser is sent them over https, held to its ceiling together", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      sentOf,
      stylesheetHead,
    );

    expect(measured.outputs).toEqual([
      "public/dist/Index.js",
      "public/dist/Login.js",
      "public/dist/chunk-SHARED12.js",
    ]);
    expect(measured.scriptBytes).toBe(scriptBytes);
    expect(measured.headBytes).toBe(stylesheetBytes);
    expect(measured.bytes).toBe(scriptBytes + stylesheetBytes);
    // Its entry among them, told apart (#12415).
    expect(measured.entry).toEqual({
      name: "Index.js",
      bytes: entrySent.brotli,
      gzipBytes: entrySent.gzip,
    });
    // And over plain http, as gzip: told, and held to nothing.
    expect(measured.gzipBytes).toBe(scriptGzipBytes + shipped(STYLESHEET).gzip);
    expect(measured.gzipBytes).toBeGreaterThan(measured.bytes);

    // Its <head> alone can take it over.
    const tight: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(scriptBytes + stylesheetBytes - 1),
      sentOf,
      stylesheetHead,
    );

    expect(tight.over).toBe(true);
    expect(tight.headroom).toBe(-1);
  });

  test("is its scripts alone where no <head> is given", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      sentOf,
    );

    expect(measured.bytes).toBe(scriptBytes);
    expect(measured.gzipBytes).toBe(scriptGzipBytes);
    expect(measured.headBytes).toBe(0);
    expect(Budgets.describe(measured)).not.toContain("<head>");
  });

  test("says what its <head> loads, and the runtime the stylesheet stands in for", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      sentOf,
      {
        assets: [
          {
            name: "tailwind-0123456789AB.css",
            bytes: 14504,
            gzipBytes: 18733,
          },
        ],
        inPlaceOf: {
          name: "Tailwind's runtime",
          bytes: 107008,
          gzipBytes: 131806,
        },
      },
    );
    const kib: (bytes: number) => string = (bytes: number): string => {
      return `${(bytes / 1024).toFixed(1)} KiB`;
    };

    expect(Budgets.describe(measured)).toBe(
      `Accounts sign-in (/accounts/login): ${kib(scriptBytes + 14504)} as brotli over https (${kib(scriptGzipBytes + 18733)} as gzip over plain http) in 3 files (the entry, Index.js, ${kib(entrySent.brotli)} of it) and its <head>'s tailwind-0123456789AB.css (14.2 KiB, in place of Tailwind's runtime's 104.5 KiB), ceiling 1024.0 KiB, ${kib(1024 * 1024 - scriptBytes - 14504)} under it`,
    );
  });

  test("is its frontend's entry and what that imports statically, for a page with no route of its own (#12415)", () => {
    const entryOnly: Page = {
      frontend: "Dashboard",
      page: "a project's home (/dashboard/:projectId/home)",
      ceiling: 1024 * 1024,
    };
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      entryOnly,
      sentOf,
      stylesheetHead,
    );
    const entryAndShared: Array<string> = [
      "public/dist/Index.js",
      "public/dist/chunk-SHARED12.js",
    ];

    // Neither another page's chunk nor one the entry loads lazily.
    expect(measured.outputs).toEqual(entryAndShared);
    expect(measured.scriptBytes).toBe(
      entryAndShared.reduce((sum: number, file: string): number => {
        return sum + shipped(SCRIPTS[file]!).brotli;
      }, 0),
    );
    expect(measured.bytes).toBe(measured.scriptBytes + stylesheetBytes);
    expect(measured.entry.name).toBe("Index.js");
    expect(measured.route).toBeUndefined();
    expect(Budgets.describe(measured)).toMatch(
      /^Dashboard a project's home \(\/dashboard\/:projectId\/home\): [\d.]+ KiB as brotli over https \([\d.]+ KiB as gzip over plain http\) in 2 files \(the entry, Index\.js, [\d.]+ KiB of it\) and its <head>'s tailwind-0123456789AB\.css /,
    );
  });

  test("names its entry by the file the build wrote: one named for its content in a production build (#12411)", () => {
    const hashed: unknown = {
      outputs: {
        "public/dist/Index-0123ABCD.js": {
          entryPoint: "src/Index.tsx",
          imports: [],
          inputs: {},
        },
      },
    };
    const contents: Buffer = Buffer.from("entry();".repeat(4000));
    const measured: Measured = Budgets.measurePage(
      hashed,
      {
        frontend: "Dashboard",
        page: "a project's home (/dashboard/:projectId/home)",
        ceiling: 1024 * 1024,
      },
      (): Sent => {
        return shipped(contents);
      },
    );

    expect(measured.outputs).toEqual(["public/dist/Index-0123ABCD.js"]);
    expect(measured.entry).toEqual({
      name: "Index-0123ABCD.js",
      bytes: shipped(contents).brotli,
      gzipBytes: shipped(contents).gzip,
    });
    // The whole page is its entry: all of it.
    expect(measured.bytes).toBe(measured.entry.bytes);
    expect(Budgets.describe(measured)).toContain(
      ` in 1 files (the entry, Index-0123ABCD.js, ${(measured.entry.bytes / 1024).toFixed(1)} KiB of it), ceiling 1024.0 KiB, `,
    );
  });

  test("is its entry, each route's chunk on the way and what they import statically, for a page a route of another page loads (#12633)", () => {
    // The entry loads the routes lazily, and the routes the page.
    const nested: unknown = {
      outputs: {
        "public/dist/Index.js": {
          entryPoint: "src/Index.tsx",
          imports: [
            { path: "public/dist/chunk-SHARED12.js", kind: "import-statement" },
            { path: "public/dist/Routes.js", kind: "dynamic-import" },
          ],
          inputs: {},
        },
        "public/dist/chunk-SHARED12.js": { imports: [], inputs: {} },
        "public/dist/Routes.js": {
          entryPoint: "src/Routes/MonitorsRoutes.tsx",
          imports: [
            { path: "public/dist/chunk-LIST1234.js", kind: "import-statement" },
            { path: "public/dist/Create.js", kind: "dynamic-import" },
            { path: "public/dist/Other.js", kind: "dynamic-import" },
          ],
          inputs: {},
        },
        "public/dist/chunk-LIST1234.js": { imports: [], inputs: {} },
        "public/dist/Create.js": {
          entryPoint: "src/Pages/Monitor/Create.tsx",
          imports: [
            { path: "public/dist/chunk-FORM1234.js", kind: "import-statement" },
          ],
          inputs: {},
        },
        "public/dist/chunk-FORM1234.js": { imports: [], inputs: {} },
        "public/dist/Other.js": {
          entryPoint: "src/Pages/Monitor/Other.tsx",
          imports: [],
          inputs: {},
        },
      },
    };
    const contents: Buffer = Buffer.from("page();".repeat(400));
    const measured: Measured = Budgets.measurePage(
      nested,
      {
        frontend: "Dashboard",
        page: "a new monitor (/dashboard/:projectId/monitors/create)",
        route: [
          "src/Routes/MonitorsRoutes.tsx",
          "src/Pages/Monitor/Create.tsx",
        ],
        ceiling: 1024 * 1024,
      },
      (): Sent => {
        return shipped(contents);
      },
    );

    // Neither another page the routes load nor what the page loads lazily.
    expect(measured.outputs).toEqual([
      "public/dist/Create.js",
      "public/dist/Index.js",
      "public/dist/Routes.js",
      "public/dist/chunk-FORM1234.js",
      "public/dist/chunk-LIST1234.js",
      "public/dist/chunk-SHARED12.js",
    ]);
    expect(measured.bytes).toBe(6 * shipped(contents).brotli);
    expect(measured.entry.name).toBe("Index.js");
  });

  test("fails the run where it carries a module its page leaves out, and says which, but not for one only a later chunk carries (#12645)", () => {
    const leaving: (leavesOut: Array<string>) => Page = (
      leavesOut: Array<string>,
    ): Page => {
      return { ...pageWithCeiling(1024 * 1024), leavesOut: leavesOut };
    };
    const outputs: Record<string, unknown> = (
      METAFILE as { outputs: Record<string, unknown> }
    ).outputs;
    // A module of Common as a frontend's build names it.
    const TABLE: string = "../../../Common/Types/PermissionHelper.ts";

    // React is in the chunk the entry imports statically: the frontend's own copy.
    const react: string = "App/FeatureSet/Accounts/node_modules/react/index.js";
    const carried: Measured = Budgets.measurePage(
      METAFILE,
      leaving([react]),
      sentOf,
    );

    expect(carried.leftOutLoaded).toEqual([react]);
    expect(carried.over).toBe(false);
    expect(Budgets.report([carried]).failed).toBe(true);
    expect(Budgets.describe(carried)).toContain(
      `It loads ${react}, which it leaves out (leavesOut).`,
    );

    // Common's module only in the chunk the entry loads lazily: left out.
    const lazily: Measured = Budgets.measurePage(
      {
        outputs: {
          ...outputs,
          "public/dist/chunk-LAZY1234.js": {
            imports: [],
            inputs: { [TABLE]: { bytesInOutput: 295841 } },
          },
        },
      },
      leaving(["Common/Types/PermissionHelper.ts"]),
      sentOf,
    );

    expect(lazily.leftOutLoaded).toEqual([]);
    expect(Budgets.report([lazily]).failed).toBe(false);
    expect(Budgets.describe(lazily)).not.toContain("leavesOut");

    // The same module in the chunk the entry imports statically: loaded.
    const statically: Measured = Budgets.measurePage(
      {
        outputs: {
          ...outputs,
          "public/dist/chunk-SHARED12.js": {
            imports: [],
            inputs: {
              "node_modules/react/index.js": { bytesInOutput: 9000 },
              [TABLE]: { bytesInOutput: 295841 },
            },
          },
        },
      },
      leaving(["Common/Types/PermissionHelper.ts"]),
      sentOf,
    );

    expect(statically.leftOutLoaded).toEqual([
      "Common/Types/PermissionHelper.ts",
    ]);
    expect(Budgets.report([statically]).failed).toBe(true);

    // A module of another frontend, as this one's build names it (#22197).
    const catalog: string =
      "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog.ts";
    const ofAnotherFrontend: Measured = Budgets.measurePage(
      {
        outputs: {
          ...outputs,
          "public/dist/chunk-SHARED12.js": {
            imports: [],
            inputs: {
              "../Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog.ts":
                { bytesInOutput: 27000 },
            },
          },
        },
      },
      leaving([catalog]),
      sentOf,
    );

    expect(ofAnotherFrontend.leftOutLoaded).toEqual([catalog]);
    expect(Budgets.report([ofAnotherFrontend]).failed).toBe(true);

    // A page that leaves nothing out carries nothing it leaves out.
    expect(
      Budgets.measurePage(METAFILE, pageWithCeiling(1024 * 1024), sentOf)
        .leftOutLoaded,
    ).toEqual([]);
  });

  test("says so where its frontend's build wrote no stylesheet", () => {
    const measured: Measured = Budgets.measurePage(
      METAFILE,
      pageWithCeiling(1024 * 1024),
      sentOf,
      Budgets.headAssets([], sentOfBuilt, sentOfRuntime),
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

  /*
   * As a browser is sent each: what the build wrote beside it, and nothing
   * beside one under the build's least length, which goes as it is.
   */
  const sentOf: (file: string) => Sent = (file: string): Sent => {
    const script: Buffer | undefined = SCRIPTS[file];

    if (!script) {
      throw new Error(`Only a language's core is read: ${file}`);
    }

    if (script.length < Precompress.MINIMUM_BYTES) {
      return Budgets.sentBytes(script);
    }

    const encoded: Sent = shipped(script);

    return Budgets.sentBytes(script, (encoding: string): number | null => {
      return encoding === "br" ? encoded.brotli : encoded.gzip;
    });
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

  const faBytes: number = shipped(
    SCRIPTS["public/dist/fa-CCCCCCCC.js"]!,
  ).brotli;
  const faGzipBytes: number = shipped(
    SCRIPTS["public/dist/fa-CCCCCCCC.js"]!,
  ).gzip;
  // Under 1 KiB: the build writes no encoding, and it goes as it is.
  const zhBytes: number = SCRIPTS["public/dist/zh-CN-DDDDDDDD.js"]!.length;

  test("are each language's chunk but the fallback's, as a browser is sent it, heaviest first over https", () => {
    const measured: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(1024 * 1024),
      sentOf,
    );

    expect(zhBytes).toBeLessThan(Budgets.INGRESS_GZIP_MIN_BYTES);
    expect(measured.languages).toEqual([
      {
        language: "fa",
        file: "public/dist/fa-CCCCCCCC.js",
        bytes: faBytes,
        gzipBytes: faGzipBytes,
      },
      {
        language: "de",
        file: "public/dist/de-BBBBBBBB.js",
        bytes: shipped(SCRIPTS["public/dist/de-BBBBBBBB.js"]!).brotli,
        gzipBytes: shipped(SCRIPTS["public/dist/de-BBBBBBBB.js"]!).gzip,
      },
      {
        language: "zh-CN",
        file: "public/dist/zh-CN-DDDDDDDD.js",
        bytes: zhBytes,
        gzipBytes: zhBytes,
      },
    ]);
    expect(measured.over).toBe(false);
    expect(measured.headroom).toBe(1024 * 1024 - faBytes);
  });

  test("are held to their ceiling by the heaviest", () => {
    const at: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes),
      sentOf,
    );

    expect(at.over).toBe(false);
    expect(at.headroom).toBe(0);
    expect(at.nearCeiling).toBe(true);

    const over: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes - 1),
      sentOf,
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
      sentOf,
    );
    const kib: (bytes: number) => string = (bytes: number): string => {
      return `${(bytes / 1024).toFixed(1)} KiB`;
    };

    expect(Budgets.describeLanguageCores(roomy)).toBe(
      `Dashboard's 3 languages but en load ${kib(zhBytes)} (zh-CN) to ${kib(faBytes)} (fa) of their words before the first render, as brotli over https (up to ${kib(faGzipBytes)}, fa's, as gzip over plain http), ceiling ${kib(2 * faBytes)}, ${kib(faBytes)} under it`,
    );
    expect(Budgets.report([], [], [roomy])).toEqual({
      lines: [Budgets.describeLanguageCores(roomy)],
      failed: false,
    });

    const close: MeasuredLanguageCores = Budgets.measureLanguageCores(
      METAFILE,
      cores(faBytes + 1),
      sentOf,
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
        sentOf,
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
        ceiling: 549 * 1024,
        // As the Enterprise Edition's build loads them (#13475): see "the Enterprise Edition's budgets".
        enterpriseCeiling: 564 * 1024,
      },
    ]);

    const source: string = fs.readFileSync(
      path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
      "utf8",
    );

    expect(source).toMatch(
      /\/\/ 2026-12-03: 827,760 \(Norwegian\) to 1,113,777 bytes \(Persian\)/,
    );
    expect(source).toMatch(
      /\/\/ 2026-12-03: counted as a browser is sent it \(#12520\): 588,174 \(Simplified Chinese\) to 808,436 bytes \(Persian\)/,
    );

    /*
     * Lowered as the guided setups' words left the core (#12412), and as
     * the sentences no code spells any more left every locale (#12562):
     * each time to about 2% above the heaviest it measured, in whole KiB.
     */
    const guidedSetups: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-03: ([\d,]+) \(Simplified Chinese\) to ([\d,]+) bytes \(Persian\), the guided setups' words loading with their pages[^\n]*\(#12412\)[^\n]*The ceiling lowered to about 2% above the heaviest\.\n/,
    );

    expect(guidedSetups).not.toBeNull();
    expect(
      Math.ceil((Number(guidedSetups![2]!.replace(/,/g, "")) * 1.02) / 1024),
    ).toBe(800);

    // A later change's note may sit between it and the ceiling, which took more off (#12651).
    const lowered: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-03: ([\d,]+) \(Simplified Chinese\) to ([\d,]+) bytes \(Arabic\), the 2,547 sentences no code spells any more taken out of every locale \(#12562[^\n]*The ceiling lowered to about 2% above the heaviest\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/,
    );

    expect(lowered).not.toBeNull();
    expect(Number(lowered![4])).toBeLessThanOrEqual(
      Math.ceil((Number(lowered![2]!.replace(/,/g, "")) * 1.02) / 1024),
    );
    expect(Number(lowered![4]) * 1024).toBe(Budgets.LANGUAGE_CORES[0]!.ceiling);

    /*
     * Lowered again as the command palette's and Ask AI's words left every
     * core: each is an area of its own, which brings its words with its
     * code (#12651). To about 2% above the heaviest it measured, in whole
     * KiB. Later changes' notes may sit between it and the ceiling, which
     * took more off.
     */
    const surfaces: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-04: ([\d,]+) \([A-Za-z ]+\) to ([\d,]+) bytes \([A-Za-z ]+\), the command palette's and Ask AI's words loading with them[^\n]*\(#12651\): ([\d,]+) \([A-Za-z ]+\) to ([\d,]+) bytes \([A-Za-z ]+\) less a language[^\n]*The ceiling lowered to about 2% above the heaviest\.\n(?:\s*\/\/ [^\n]*\n)*\s*ceiling: (\d+) \* KIB,/,
    );

    expect(surfaces).not.toBeNull();
    // Every language's core lost the two surfaces' words.
    expect(Number(surfaces![3]!.replace(/,/g, ""))).toBeGreaterThan(0);
    expect(Number(surfaces![5])).toBeLessThanOrEqual(
      Math.ceil((Number(surfaces![2]!.replace(/,/g, "")) * 1.02) / 1024),
    );
    expect(Number(surfaces![5]) * 1024).toBe(
      Budgets.LANGUAGE_CORES[0]!.ceiling,
    );

    // The last note beside either edition's ceiling is what it was set by.
    const lastNotes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ \d{4}-\d{2}-\d{2}: [\d,]+ \([A-Za-z ]+\) to ([\d,]+) bytes \([A-Za-z ]+\), [^\n]* The ceiling lowered to about 2% above the heaviest\.\n\s*(?:ceiling|enterpriseCeiling): (\d+) \* KIB,/g,
      ),
    ];

    expect(lastNotes).toHaveLength(2);

    for (const note of lastNotes) {
      expect(Number(note[2])).toBe(
        Math.ceil((Number(note[1]!.replace(/,/g, "")) * 1.02) / 1024),
      );
    }
  });
});

describe("the pages' ceilings", () => {
  const source: string = fs.readFileSync(
    path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
    "utf8",
  );
  // The public pages, held to a ceiling before the Dashboard's were.
  const PUBLIC_FRONTENDS: Array<string> = [
    "Accounts",
    "StatusPage",
    "PublicDashboard",
  ];
  const publicPages: Array<Page> = Budgets.PAGES.filter(
    (page: Page): boolean => {
      return PUBLIC_FRONTENDS.includes(page.frontend);
    },
  );
  // The monitor pages a route of the monitors' loads, held to a ceiling from 2026-12-04 (#12633).
  const MONITOR_PAGES: Array<string> = [
    "a new monitor (/dashboard/:projectId/monitors/create)",
    "a monitor's criteria (/dashboard/:projectId/monitors/:id/criteria)",
  ];
  /*
   * The Admin Dashboard's: Users, where /admin lands, the line that held
   * every page together until each loaded when it is first opened
   * (2026-12-08); and OneUptime Health, held to a ceiling from that day.
   */
  const ADMIN_USERS: string = "Users, where /admin lands (/admin/users)";
  const ADMIN_HEALTH: string = "OneUptime Health (/admin/health)";
  // The pages held to a ceiling on 2026-12-03, beside which every note of that day is.
  const pagesOf1203: Array<Page> = Budgets.PAGES.filter(
    (page: Page): boolean => {
      return !MONITOR_PAGES.includes(page.page) && page.page !== ADMIN_HEALTH;
    },
  );

  test("are the public pages' and the Dashboard's and the Admin Dashboard's (#12415, #12633)", () => {
    expect(
      Budgets.PAGES.map((page: Page): string => {
        return `${page.frontend}: ${page.page}`;
      }),
    ).toEqual([
      "Accounts: sign-in (/accounts/login)",
      "Accounts: sign-up (/accounts/register)",
      "StatusPage: a status page",
      "PublicDashboard: a public dashboard",
      "Dashboard: a project's home (/dashboard/:projectId/home)",
      "Dashboard: a project's monitors (/dashboard/:projectId/monitors)",
      "Dashboard: a new monitor (/dashboard/:projectId/monitors/create)",
      "Dashboard: a monitor's criteria (/dashboard/:projectId/monitors/:id/criteria)",
      `AdminDashboard: ${ADMIN_USERS}`,
      `AdminDashboard: ${ADMIN_HEALTH}`,
    ]);
    expect(publicPages).toHaveLength(4);
    expect(pagesOf1203).toHaveLength(7);
  });

  test("each public page's says beside it when its <head> was first counted", () => {
    expect(
      source.match(/\/\/ 2026-12-03: its <head> counted too \(headAssets\)/g),
    ).toHaveLength(publicPages.length);
  });

  test("each public page's says beside it when it was first held to what a browser is sent over https (#12520)", () => {
    // Each page's; the Dashboard languages' says so too (above).
    expect(
      source.match(
        /\/\/ 2026-12-03: counted as a browser is sent it \(#12520\): [\d,]+ bytes \(/g,
      ),
    ).toHaveLength(publicPages.length);
  });

  test("the Dashboard's and the Admin Dashboard's each say beside them when they were first held to one, and what they measured (#12415)", () => {
    expect(
      source.match(
        /\/\/ 2026-12-03: first held to a ceiling \(#12415\): [\d,]+ bytes \([\d.]+ KiB\) in [\d,]+ files as a browser is sent them over https, the entry [\d,]+ of it and its <head>'s Tailwind stylesheet [\d,]+; plain http's gzip counts [\d,]+\. The ceiling about 2% above it\./g,
      ),
    ).toHaveLength(pagesOf1203.length - publicPages.length);
  });

  test("each says beside it what loading moment-timezone's time zone data from 1970 on took off it, and its ceiling was lowered with it (#12417)", () => {
    expect(
      source.match(
        /\/\/ 2026-12-03: [\d,]+ bytes \([\d.]+ KiB\), loading moment-timezone's time zone data from 1970 on \(#12417\): [\d,]+ bytes less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\./g,
      ),
    ).toHaveLength(pagesOf1203.length);
  });

  test("the monitors' says beside it what loading each page but the list when it is opened took off it, its ceiling lowered with it, and home's what that cost (#12616)", () => {
    const monitors: Page | undefined = Budgets.PAGES.find(
      (page: Page): boolean => {
        return (
          page.page === "a project's monitors (/dashboard/:projectId/monitors)"
        );
      },
    );
    const note: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, loading each page but the list when it is first opened \(#12616\): ([\d,]+) bytes and [\d,]+ files less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\./,
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    expect(note).not.toBeNull();
    // At least the 1 MB the issue asked for.
    expect(bytes(note![2]!)).toBeGreaterThan(1024 * 1024);
    /*
     * Lowered to about 2% above what it measured, in whole KiB, or lower
     * since, as the notes after it say (#12416, #12424, #12412).
     */
    expect(monitors?.ceiling).toBeLessThanOrEqual(
      Math.ceil((bytes(note![1]!) * 1.02) / 1024) * 1024,
    );
    /*
     * Home loads the same modules as before, but the ones it shares with
     * the monitors' pages are split by which of them reaches each.
     */
    expect(source).toMatch(
      /\/\/ 2026-12-03: [\d,]+ bytes \([\d.]+ KiB\) in [\d,]+ files, the monitors' pages loading when they are first opened \(#12616\): the same [\d,]+ modules, but the ones those pages share with it are cut into [\d,]+ more files, [\d,]+ bytes more; plain http's gzip counts [\d,]+, [\d,]+ more\. The ceiling kept, [\d.]+ KiB above it\./,
    );
  });

  test("each says beside it what loading the permissions' descriptions only where one is shown took off it, its ceiling lowered with it where 2% above was lower (#12424)", () => {
    const notes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\), the permissions' descriptions loaded only by the pages that show one \(#12424\): ([\d,]+) bytes less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling (lowered to about 2% above it|kept, [\d.]+ KiB above it)\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    ];
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    expect(notes).toHaveLength(pagesOf1203.length);

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[5]);
      // A later change's note between it and the ceiling, which took more off (#12412, #12421).
      const isLoweredSince: boolean = note[4]!.trim().length > 0;

      // The descriptions were about 12 KB of every page's brotli.
      expect(bytes(note[2]!)).toBeGreaterThan(11 * 1024);
      // Never more than about 2% above what it measured...
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      // ...and lowered to it, unless it was already under it or a later change lowered it further.
      if (note[3]!.startsWith("lowered") && !isLoweredSince) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }
  });

  test("the Dashboard's pages each say beside them what fetching the command palette and Ask AI once the page has settled took off them, their ceilings lowered with it (#12412)", () => {
    const notes: Array<RegExpMatchArray> = Array.from(
      source.matchAll(
        /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, the command palette and Ask AI each a file of their own, [^\n]*\(#12412\)[^\n]*: ([\d,]+) bytes and [\d,]+ files less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    // A project's home and its monitors: every page of the Dashboard loaded both.
    expect(notes).toHaveLength(2);

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      // A later change's note between it and the ceiling, which took more off (#12421).
      const isLoweredSince: boolean = note[3]!.trim().length > 0;

      // At least half a megabyte off each, as a browser is sent it.
      expect(bytes(note[2]!)).toBeGreaterThan(512 * 1024);
      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      if (!isLoweredSince) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }
  });

  test("each page that draws OneUptime's logo says beside it what loading the logo as a file of its own took off it, its ceiling lowered with it, and the pages that draw none have no such note (#12421)", () => {
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };
    // The notes beside a page: from its name to its ceiling.
    const notesOf: (page: Page) => string = (page: Page): string => {
      const start: number = source.indexOf(
        `page: ${JSON.stringify(page.page)}`,
      );
      const end: number = source.indexOf("ceiling:", start);

      expect([page.page, start >= 0 && end > start]).toEqual([page.page, true]);

      return source.slice(start, end);
    };
    // Its note, and the notes after it, down to the ceiling.
    const NOTE: RegExp =
      /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\), OneUptime's (wordmark an image file of its own|wordmark and mark image files of their own), not base64 inside a script \(#12421\): ([\d,]+) bytes less; plain http's gzip counts [\d,]+, [\d,]+ less\. The (?:page|header) loads [^\n]+, and no ceiling counts an image\. The ceiling lowered to about 2% above it\.\n((?:[ \t]*\/\/ [^\n]*\n)*)\s*$/;
    // The pages whose frontends draw ProductLogo, and what each draws.
    const DRAWN: Record<string, string> = {
      Accounts: "wordmark an image file of its own",
      Dashboard: "wordmark and mark image files of their own",
      AdminDashboard: "wordmark an image file of its own",
    };

    for (const page of pagesOf1203) {
      const notes: string = notesOf(page);
      const drawn: string | undefined = DRAWN[page.frontend];

      if (!drawn) {
        // The status page and the public dashboard: built as they were.
        expect([page.page, notes.includes("#12421")]).toEqual([
          page.page,
          false,
        ]);
        continue;
      }

      const note: RegExpMatchArray | null = notes.match(NOTE);

      expect([page.page, note?.[2]]).toEqual([page.page, drawn]);

      /*
       * The wordmark was 7,317 bytes of each of these pages' brotli as a
       * data: URL; the Dashboard's mark about 2.7 KB more. Its address
       * stands in for each.
       */
      expect(bytes(note![3]!)).toBeGreaterThan(
        page.frontend === "Dashboard" ? 9.5 * 1024 : 7 * 1024,
      );
      const twoPercentAbove: number =
        Math.ceil((bytes(note![1]!) * 1.02) / 1024) * 1024;
      // A later change's note between it and the ceiling, which took more off (#12418).
      const isLoweredSince: boolean = note![4]!.trim().length > 0;

      // Lowered to about 2% above what it measured, in whole KiB, or lower since.
      expect([page.page, page.ceiling <= twoPercentAbove]).toEqual([
        page.page,
        true,
      ]);
      if (!isLoweredSince) {
        expect([page.page, page.ceiling]).toEqual([page.page, twoPercentAbove]);
      }
    }
  });

  test("each says beside it what writing its scripts in ES2020 as the source is took off it, its ceiling lowered with it (#12418)", () => {
    const notes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\), its scripts written in ES2020 as the source is, not rewritten for ES2017 \(#12418\): ([\d,]+) bytes less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    ];
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    // Every page: every frontend is built for the one target.
    expect(notes).toHaveLength(pagesOf1203.length);

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      // A later change's note between it and the ceiling, which took more off.
      const isLoweredSince: boolean = note[3]!.trim().length > 0;

      expect(bytes(note[2]!)).toBeGreaterThan(5 * 1024);
      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      if (!isLoweredSince) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }
  });

  test("each page with a table says beside it what loading Import JSON's dialog when it is opened took off it, its ceiling lowered with it (#12634)", () => {
    const notes: Array<RegExpMatchArray> = Array.from(
      source.matchAll(
        /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, Import JSON's dialog loaded when it is opened, not with every table, [^\n]*\(#12634\): ([\d,]+) bytes (?:and [\d,]+ files )?less[^\n]*; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    // A project's monitors and the Admin Dashboard draw tables; a project's home draws none first.
    expect(notes).toHaveLength(2);

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      // A later change's note between it and the ceiling, which took more off.
      const isLoweredSince: boolean = note[3]!.trim().length > 0;

      // The dialog, the code editor and js-yaml: some 24 KB of each as a browser is sent it.
      expect(bytes(note[2]!)).toBeGreaterThan(20 * 1024);
      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      if (!isLoweredSince) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }
  });

  test("each page with a table says beside it what loading highlight.js the first time a code block shows code took off it, its ceiling lowered with it (#12635)", () => {
    const notes: Array<RegExpMatchArray> = Array.from(
      source.matchAll(
        /\/\/ 2026-12-03: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, highlight\.js and the grammars a code block colours code with loaded the first time one shows code, [^\n]*\(#12635\): ([\d,]+) bytes (?:and [\d,]+ files? )?less[^\n]*; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    // A project's monitors and the Admin Dashboard draw tables; a project's home draws none first.
    expect(notes).toHaveLength(2);

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      // A later change's note between it and the ceiling, which took more off.
      const isLoweredSince: boolean = note[3]!.trim().length > 0;

      // highlight.js's core and the grammars: some 28 KB of each as a browser is sent it.
      expect(bytes(note[2]!)).toBeGreaterThan(24 * 1024);
      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      if (!isLoweredSince) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }
  });

  test("the status page's says beside it what keeping PermissionHelper's table out of its first load took off it, its ceiling lowered with it, and it leaves the table out (#12645)", () => {
    const statusPage: Page | undefined = Budgets.PAGES.find(
      (page: Page): boolean => {
        return page.frontend === "StatusPage";
      },
    );
    const note: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-04: ([\d,]+) bytes \([\d.]+ KiB\), PermissionHelper's table in a module of its own, which only a page that shows a permission's title loads \(#12645\): ([\d,]+) bytes less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/,
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    expect(note).not.toBeNull();

    const twoPercentAbove: number = Math.ceil((bytes(note![1]!) * 1.02) / 1024);
    const ceiling: number = Number(note![4]);

    // The table was some 12 KB of the page's brotli.
    expect(bytes(note![2]!)).toBeGreaterThan(11 * 1024);
    expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
    // A later change's note between it and the ceiling may have lowered it further.
    if (note![3]!.trim().length === 0) {
      expect(ceiling).toBe(twoPercentAbove);
    }
    expect(statusPage?.ceiling).toBe(ceiling * 1024);
    // Under that 2%, the table could come back unnoticed: the run fails on it instead.
    expect(statusPage?.leavesOut).toEqual(["Common/Types/PermissionHelper.ts"]);
    // Only a public dashboard leaves it out too (#22197): every other page loads the permission gate, which names permissions by their titles.
    expect(
      Budgets.PAGES.filter((page: Page): boolean => {
        return (page.leavesOut || []).includes(
          "Common/Types/PermissionHelper.ts",
        );
      }).map((page: Page): string => {
        return page.frontend;
      }),
    ).toEqual(["StatusPage", "PublicDashboard"]);
  });

  test("the public dashboard's says beside it what leaving out the editor, the forms and the permissions' table took off it, its ceiling lowered with it, and it leaves them out (#22197)", () => {
    const publicDashboard: Page | undefined = Budgets.PAGES.find(
      (page: Page): boolean => {
        return page.frontend === "PublicDashboard";
      },
    );
    const note: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-30: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, without what only editing a board needs, the forms and the permissions' table \(#22197\): ([\d,]+) bytes and [\d,]+ files less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/,
    );
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    expect(note).not.toBeNull();

    const twoPercentAbove: number = Math.ceil((bytes(note![1]!) * 1.02) / 1024);
    const ceiling: number = Number(note![4]);

    // The table alone is some 18 KB of the page's brotli.
    expect(bytes(note![2]!)).toBeGreaterThan(60 * 1024);
    expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
    // A later change's note between it and the ceiling may have lowered it further.
    if (note![3]!.trim().length === 0) {
      expect(ceiling).toBe(twoPercentAbove);
    }
    expect(publicDashboard?.ceiling).toBe(ceiling * 1024);
    // Under that 2%, any of them but the table could come back unnoticed: the run fails on it instead.
    expect(publicDashboard?.leavesOut).toEqual([
      "Common/Types/PermissionHelper.ts",
      "Common/UI/Components/Forms/BasicForm.tsx",
      "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog.ts",
      "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetVisualPreview.tsx",
    ]);
  });

  test("a module a page leaves out is one the repository has, by its path from packages/: a moved or misspelled one would hold nothing", () => {
    const packages: string = path.resolve(__dirname, "..", "..", "..");
    const missing: Array<string> = Budgets.PAGES.flatMap(
      (page: Page): Array<string> => {
        return page.leavesOut || [];
      },
    ).filter((module: string): boolean => {
      return !fs.existsSync(path.join(packages, module));
    });

    expect(missing).toEqual([]);
  });

  test("a page names the route that draws it, and one a route of another page loads names each on the way: no frontend's entry draws a page, which every other would load with it (#12633, #22229)", () => {
    const routes: Record<string, string | Array<string> | undefined> = {};

    for (const page of Budgets.PAGES) {
      routes[`${page.frontend}: ${page.page}`] = page.route;
    }

    for (const [page, route] of Object.entries(routes)) {
      expect([page, route !== undefined]).toEqual([page, true]);
    }

    // Which the Dashboard's entry drew until 2026-12-30, so that every page loaded it first.
    expect(
      routes["Dashboard: a project's home (/dashboard/:projectId/home)"],
    ).toBe("src/Pages/Home/Home.tsx");
    // Init, which /admin opens on, then the page it sends a master admin to.
    expect(routes[`AdminDashboard: ${ADMIN_USERS}`]).toEqual([
      "src/Pages/Init/Init.tsx",
      "src/Pages/Users/Index.tsx",
    ]);
    expect(routes[`AdminDashboard: ${ADMIN_HEALTH}`]).toEqual([
      "src/Pages/Init/Init.tsx",
      "src/Pages/Health/Index.tsx",
    ]);
    // The list, a page App.tsx loads itself (#12722).
    expect(
      routes[
        "Dashboard: a project's monitors (/dashboard/:projectId/monitors)"
      ],
    ).toBe("src/Pages/Monitor/Monitors.tsx");
    expect(
      routes[
        "Dashboard: a new monitor (/dashboard/:projectId/monitors/create)"
      ],
    ).toEqual([
      "src/Routes/MonitorsRoutes.tsx",
      "src/Pages/Monitor/Create.tsx",
    ]);
    expect(
      routes[
        "Dashboard: a monitor's criteria (/dashboard/:projectId/monitors/:id/criteria)"
      ],
    ).toEqual([
      "src/Routes/MonitorsRoutes.tsx",
      "src/Pages/Monitor/View/Criteria.tsx",
    ]);

    for (const page of publicPages) {
      expect(page.route).toMatch(/^src\/Pages\/.+\.tsx$/);
    }
  });

  test("the monitors' list, a new monitor and a monitor's criteria each say beside them what the routes no longer bringing the list took off them, their ceilings lowered with it (#12722)", () => {
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };
    // Each page, and the least its note may say came off it.
    const PAGES_AND_LEAST: Array<[string, number]> = [
      // The routes' own code and a monitor's frame, which the list does not draw.
      ["a project's monitors (/dashboard/:projectId/monitors)", 8 * 1024],
      // The list's, which these pages never drew.
      ["a new monitor (/dashboard/:projectId/monitors/create)", 80 * 1024],
      [
        "a monitor's criteria (/dashboard/:projectId/monitors/:id/criteria)",
        80 * 1024,
      ],
    ];

    for (const [name, least] of PAGES_AND_LEAST) {
      const page: Page | undefined = Budgets.PAGES.find(
        (each: Page): boolean => {
          return each.page === name;
        },
      );
      const start: number = source.indexOf(`page: "${name}"`);
      const notes: string = source.slice(
        start,
        source.indexOf("ceiling:", start),
      );
      const note: RegExpMatchArray | null = notes.match(
        /\/\/ 2026-12-04: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, [^\n]*\(#12722\): ([\d,]+) bytes and [\d,]+ files less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*$/,
      );

      expect([name, note !== null]).toEqual([name, true]);
      expect([name, bytes(note![2]!) >= least]).toEqual([name, true]);

      const twoPercentAbove: number =
        Math.ceil((bytes(note![1]!) * 1.02) / 1024) * 1024;

      expect([name, page!.ceiling <= twoPercentAbove]).toEqual([name, true]);
      // A later change's note between it and the ceiling may lower it further.
      if (note![3]!.trim().length === 0) {
        expect([name, page!.ceiling]).toEqual([name, twoPercentAbove]);
      }
    }
  });

  test("the monitor pages a route of the monitors' loads each say beside them when they were first held to one, and what they measured, the ceiling about 2% above it (#12633)", () => {
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    for (const name of MONITOR_PAGES) {
      const page: Page | undefined = Budgets.PAGES.find(
        (each: Page): boolean => {
          return each.page === name;
        },
      );
      const start: number = source.indexOf(`page: "${name}"`);
      const notes: string = source.slice(
        start,
        source.indexOf("ceiling:", start),
      );
      const note: RegExpMatchArray | null = notes.match(
        /\/\/ 2026-12-04: first held to a ceiling \(#12633\): ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files as a browser is sent them over https, the entry [\d,]+ of it and its <head>'s Tailwind stylesheet [\d,]+; plain http's gzip counts [\d,]+\. The ceiling about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*$/,
      );

      expect([name, note !== null]).toEqual([name, true]);

      const twoPercentAbove: number =
        Math.ceil((bytes(note![1]!) * 1.02) / 1024) * 1024;

      expect([name, page!.ceiling <= twoPercentAbove]).toEqual([name, true]);
      // A later change's note between it and the ceiling may lower it further.
      if (note![2]!.trim().length === 0) {
        expect([name, page!.ceiling]).toEqual([name, twoPercentAbove]);
      }
      // Heavier than the monitors' list, whose routes they load first.
      expect(page!.ceiling).toBeGreaterThan(
        Budgets.PAGES.find((each: Page): boolean => {
          return (
            each.page ===
            "a project's monitors (/dashboard/:projectId/monitors)"
          );
        })!.ceiling,
      );
    }
  });

  /*
   * Until 18.5.0 the Admin Dashboard's entry drew every page, and one line
   * held them all together, until the pages OneUptime Health and Settings
   * gained took it over its ceiling. Each page loads when it is first opened
   * now (src/App.tsx), and the line holds the page /admin lands on, which a
   * second line, OneUptime Health's, joins: each far under what every page
   * together weighed, so neither ceiling is above the old one.
   */
  test("the Admin Dashboard's Users says beside it what loading each page when it is first opened took off it, and OneUptime Health when it was first held to a ceiling, each ceiling about 2% above what it measured", () => {
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };
    const notesOf: (name: string) => string = (name: string): string => {
      const start: number = source.indexOf(`page: ${JSON.stringify(name)}`);

      expect([name, start >= 0]).toEqual([name, true]);

      return source.slice(start, source.indexOf("ceiling:", start));
    };
    const pageNamed: (name: string) => Page = (name: string): Page => {
      return Budgets.PAGES.find((each: Page): boolean => {
        return each.page === name;
      })!;
    };
    const twoPercentAbove: (measured: string) => number = (
      measured: string,
    ): number => {
      return Math.ceil((bytes(measured) * 1.02) / 1024) * 1024;
    };

    const users: RegExpMatchArray | null = notesOf(ADMIN_USERS).match(
      /\/\/ 2026-12-08: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, every page a file of its own, which loads when it is first opened \(src\/App\.tsx\), [^\n]*: ([\d,]+) bytes less than every page together, [^\n]*?([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, [^\n]*; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*$/,
    );

    expect(users).not.toBeNull();
    // What it measured is what every page together weighed, less what it says came off.
    expect(bytes(users![1]!) + bytes(users![2]!)).toBe(bytes(users![3]!));
    // Every page together was some 1.3 MB, the page /admin lands on under 0.9 MB.
    expect(bytes(users![2]!)).toBeGreaterThan(300 * 1024);
    expect(pageNamed(ADMIN_USERS).ceiling).toBeLessThanOrEqual(
      twoPercentAbove(users![1]!),
    );
    // A later change's note between it and the ceiling may lower it further.
    if (users![4]!.trim().length === 0) {
      expect(pageNamed(ADMIN_USERS).ceiling).toBe(twoPercentAbove(users![1]!));
    }

    const health: RegExpMatchArray | null = notesOf(ADMIN_HEALTH).match(
      /\/\/ 2026-12-08: first held to a ceiling of its own: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files as a browser is sent them over https, the entry [\d,]+ of it and its <head>'s Tailwind stylesheet [\d,]+; plain http's gzip counts [\d,]+\. The ceiling about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*$/,
    );

    expect(health).not.toBeNull();
    expect(pageNamed(ADMIN_HEALTH).ceiling).toBeLessThanOrEqual(
      twoPercentAbove(health![1]!),
    );
    if (health![2]!.trim().length === 0) {
      expect(pageNamed(ADMIN_HEALTH).ceiling).toBe(
        twoPercentAbove(health![1]!),
      );
    }

    // Each far under the ceiling every page together was held to, 1192 KiB.
    for (const name of [ADMIN_USERS, ADMIN_HEALTH]) {
      expect([name, pageNamed(name).ceiling < 1192 * 1024]).toEqual([
        name,
        true,
      ]);
    }
  });

  /*
   * Every page drew models, and with them typeorm's whole browser build,
   * for its decorators: a browser build answers "typeorm" with
   * Common/UI/TypeOrmInBrowser.ts now (#13475).
   */
  test("each says beside it what loading typeorm's decorators alone, not typeorm's browser build, took off it, its ceiling lowered with it, and one raised since says what for (#13475)", () => {
    const notes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ 2026-12-10: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, typeorm's decorators [^\n]*\(#13475\): ([\d,]+) bytes and [\d,]+ files less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    ];
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    const twoPercentAbove: (measured: string) => number = (
      measured: string,
    ): number => {
      return Math.ceil((bytes(measured) * 1.02) / 1024);
    };

    // Every page: every frontend draws models.
    expect(notes).toHaveLength(Budgets.PAGES.length);

    for (const note of notes) {
      const ceiling: number = Number(note[4]);
      // Later changes' notes between it and the ceiling: most took more off.
      const later: string = note[3]!.trim();
      const raised: RegExpMatchArray | null = later.match(RAISED_SINCE);

      // typeorm's browser build and what it brought: some 46 KiB of each page as a browser is sent it.
      expect(bytes(note[2]!)).toBeGreaterThan(40 * 1024);

      if (raised) {
        expect(ceiling).toBe(twoPercentAbove(raised[1]!));
        continue;
      }

      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove(note[1]!));
      if (later.length === 0) {
        expect(ceiling).toBe(twoPercentAbove(note[1]!));
      }
    }
  });

  /*
   * The server setup card draws for a master admin of a self-hosted server
   * alone, and came with Home, in the Dashboard's entry, with the checklist
   * it reads: Home loads it as a file of its own now, for those readers
   * alone (src/Components/ServerSetup/LazyServerSetupCard.tsx, #13475).
   */
  test("the Dashboard's pages each say beside them what loading the server setup card for a self-hosted server's master admins alone took off them, their ceilings lowered with it, and a project's home leaves the checklist out (#13475)", () => {
    const notes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ 2026-12-10: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, the server setup card a file of its own, [^\n]*\(#13475\): ([\d,]+) bytes and [\d,]+ files? less; plain http's gzip counts [\d,]+, [\d,]+ less\. The ceiling lowered to about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*ceiling: (\d+) \* KIB,/g,
      ),
    ];
    const bytes: (written: string) => number = (written: string): number => {
      return Number(written.replace(/,/g, ""));
    };

    // Every page of the Dashboard: its entry drew Home then, and the card with it.
    expect(notes).toHaveLength(
      Budgets.PAGES.filter((page: Page): boolean => {
        return page.frontend === "Dashboard";
      }).length,
    );

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      // Later changes' notes between it and the ceiling: most took more off.
      const later: string = note[3]!.trim();
      const raised: RegExpMatchArray | null = later.match(RAISED_SINCE);

      // The card, the checklist's loader and its checks: some 13 KiB of each page as a browser is sent it.
      expect(bytes(note[2]!)).toBeGreaterThan(10 * 1024);

      if (raised) {
        expect(ceiling).toBe(Math.ceil((bytes(raised[1]!) * 1.02) / 1024));
        continue;
      }

      // About 2% above what it measured, in whole KiB, or lower since.
      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      if (later.length === 0) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }

    // Under the ceiling's 2%, any of them could come back unnoticed: the run fails on it instead.
    expect(
      Budgets.PAGES.find((page: Page): boolean => {
        return page.page === "a project's home (/dashboard/:projectId/home)";
      })?.leavesOut,
    ).toEqual([
      "Common/Types/ServerSetup/ServerSetupChecklist.ts",
      // Which a code repository's model brought to every page until 2026-12-30.
      "Common/Types/DataSecurity/DataSecurityCheckCatalog.ts",
      // Which Home brought to everybody until then: a dialog of an invited member's, and who may dismiss a finding (#22229).
      "App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageModal.tsx",
      "App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthDismissalGate.ts",
    ]);
  });

  /*
   * Home came with the Dashboard's entry, and so with every page of the
   * Dashboard; what reads a rule's conditions came with ModelTable, and so
   * with every list; and the rules of the server's setup came with the one
   * question /admin asks about it, on the way to Users. Each loads where it
   * is drawn now (#22229).
   */
  describe("say what loading Home, the reading of a rule's conditions and the setup's rules only where each is drawn took off them (#22229)", () => {
    const HOME: string = "a project's home (/dashboard/:projectId/home)";
    const MONITORS: string =
      "a project's monitors (/dashboard/:projectId/monitors)";
    const EDITIONS: Array<"ceiling" | "enterpriseCeiling"> = [
      "ceiling",
      "enterpriseCeiling",
    ];
    // A note's date, what it measured, and what it says of the change.
    const NOTE_OF_22229: RegExp =
      /\/\/ \d{4}-\d{2}-\d{2}: ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files, [^\n]*\(#22229\): ([\d,]+) bytes (?:and [\d,]+ files? )?(less|more)[^\n]*\. The ceiling (lowered|raised|kept)[^\n]*\.\n((?:\s*\/\/ [^\n]*\n)*)\s*$/;

    interface Note {
      measured: number;
      moved: number;
      direction: string;
      ceiling: string;
      later: string;
    }

    const pageNamed: (name: string) => Page = (name: string): Page => {
      return Budgets.PAGES.find((page: Page): boolean => {
        return page.page === name;
      })!;
    };

    // The note of #22229 beside one edition's ceiling of a page.
    const noteOf: (
      name: string,
      edition: "ceiling" | "enterpriseCeiling",
    ) => Note = (
      name: string,
      edition: "ceiling" | "enterpriseCeiling",
    ): Note => {
      const start: number = source.indexOf(`page: ${JSON.stringify(name)}`);
      const end: number = source.indexOf(`\n    ${edition}: `, start);
      const notes: string = source.slice(start, end + 1);
      const note: RegExpMatchArray | null = notes.match(NOTE_OF_22229);

      expect([name, edition, note !== null]).toEqual([name, edition, true]);

      return {
        measured: Number(note![1]!.replace(/,/g, "")),
        moved: Number(note![2]!.replace(/,/g, "")),
        direction: note![3]!,
        ceiling: note![4]!,
        later: note![5]!.trim(),
      };
    };

    // About 2% above what the note measured, in whole KiB, unless a later note says otherwise.
    const expectCeilingOf: (
      name: string,
      edition: "ceiling" | "enterpriseCeiling",
      note: Note,
    ) => void = (
      name: string,
      edition: "ceiling" | "enterpriseCeiling",
      note: Note,
    ): void => {
      if (note.later.length > 0) {
        return;
      }

      expect([name, edition, pageNamed(name)[edition]]).toEqual([
        name,
        edition,
        Math.ceil((note.measured * 1.02) / 1024) * 1024,
      ]);
    };

    test.each([MONITORS, ...MONITOR_PAGES])(
      "%s, at least 100 KiB in both editions",
      (name: string) => {
        for (const edition of EDITIONS) {
          const note: Note = noteOf(name, edition);

          expect([edition, note.direction, note.ceiling]).toEqual([
            edition,
            "less",
            "lowered",
          ]);
          expect(note.moved).toBeGreaterThan(100 * 1024);
          expectCeilingOf(name, edition, note);
        }
      },
    );

    test("the Admin Dashboard's Users, at least 20 KiB in both editions", () => {
      for (const edition of EDITIONS) {
        const note: Note = noteOf(ADMIN_USERS, edition);

        expect([edition, note.direction, note.ceiling]).toEqual([
          edition,
          "less",
          "lowered",
        ]);
        expect(note.moved).toBeGreaterThan(20 * 1024);
        expectCeilingOf(ADMIN_USERS, edition, note);
      }
    });

    test("and Home, what being a file of its own costs it: under 1% of its first load", () => {
      for (const edition of EDITIONS) {
        const note: Note = noteOf(HOME, edition);

        expect([edition, note.direction, note.ceiling]).toEqual([
          edition,
          "more",
          "raised",
        ]);
        expect(note.moved).toBeLessThan(note.measured / 100);
        expectCeilingOf(HOME, edition, note);
      }
    });

    // Under a ceiling's 2%, the smaller ones could come back unnoticed: the run fails on each instead.
    test("the monitors leave out Home and the engine that reads a rule's conditions, Users the engine and the setup's rules", () => {
      expect(pageNamed(MONITORS).leavesOut).toEqual([
        "App/FeatureSet/Dashboard/src/Pages/Home/Home.tsx",
        "Common/Utils/Rules/RuleCriteriaMatcher.ts",
      ]);
      expect(pageNamed(ADMIN_USERS).leavesOut).toEqual([
        "Common/Utils/Rules/RuleCriteriaMatcher.ts",
        "Common/Types/ServerSetup/ServerSetupChecklist.ts",
      ]);
    });
  });
});

/*
 * THE ENTERPRISE EDITION'S FIRST LOADS (#13475).
 *
 * The compile-frontends job removes ee/, so every ceiling above holds a
 * page as the Community Edition. The Enterprise image builds the Dashboard
 * and the Admin Dashboard with ee/'s UI, and their pages were held to no
 * ceiling: on 2026-12-10 the Admin Dashboard's were some 19 KB over the
 * Community Edition's, past its ceilings. Each page of theirs has an
 * Enterprise ceiling now, set as the others are, which holds it wherever
 * its frontend's build bundled ee/ - in the compile-ee job, which asks for
 * the Enterprise Edition, and in a checkout with ee/ that does not ask for
 * the Community Edition.
 */
describe("the Enterprise Edition's budgets (#13475)", () => {
  const source: string = fs.readFileSync(
    path.resolve(__dirname, "..", "..", "Scripts", "first-load-budgets.js"),
    "utf8",
  );
  const FEATURE_SETS: string = path.resolve(
    __dirname,
    "..",
    "..",
    "..",
    "App",
    "FeatureSet",
  );
  const bytes: (written: string) => number = (written: string): number => {
    return Number(written.replace(/,/g, ""));
  };

  test("are the pages and the languages of the frontends whose build resolves ee/'s UI: the Dashboard's and the Admin Dashboard's", () => {
    expect(Budgets.ENTERPRISE_FRONTENDS).toEqual([
      "Dashboard",
      "AdminDashboard",
    ]);

    for (const frontend of Budgets.FRONTENDS) {
      const config: string = fs.readFileSync(
        path.join(FEATURE_SETS, frontend, "esbuild.config.js"),
        "utf8",
      );

      expect([
        frontend,
        config.includes('require("Common/UI/esbuild-enterprise")'),
      ]).toEqual([frontend, Budgets.ENTERPRISE_FRONTENDS.includes(frontend)]);
    }

    for (const page of Budgets.PAGES) {
      const hasOne: boolean =
        Number.isInteger(page.enterpriseCeiling) && page.enterpriseCeiling! > 0;

      expect([page.frontend, page.page, hasOne]).toEqual([
        page.frontend,
        page.page,
        Budgets.ENTERPRISE_FRONTENDS.includes(page.frontend),
      ]);
    }

    for (const cores of Budgets.LANGUAGE_CORES) {
      expect([
        cores.frontend,
        Number.isInteger(cores.enterpriseCeiling),
      ]).toEqual([
        cores.frontend,
        Budgets.ENTERPRISE_FRONTENDS.includes(cores.frontend),
      ]);
    }
  });

  test("each page's says beside it when it was first held to one, what it measured and what more than the Community Edition's, the ceiling about 2% above it", () => {
    const notes: Array<RegExpMatchArray> = [
      ...source.matchAll(
        /\/\/ 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it \(ONEUPTIME_EDITION=enterprise, #13475\): ([\d,]+) bytes \([\d.]+ KiB\) in [\d,]+ files as a browser is sent them over https, ([\d,]+) more than the Community Edition's, the entry [\d,]+ of it and its <head>'s Tailwind stylesheet [\d,]+; plain http's gzip counts [\d,]+\. The ceiling about 2% above it\.\n((?:\s*\/\/ [^\n]*\n)*)\s*enterpriseCeiling: (\d+) \* KIB,/g,
      ),
    ];

    expect(notes).toHaveLength(
      Budgets.PAGES.filter((page: Page): boolean => {
        return Budgets.ENTERPRISE_FRONTENDS.includes(page.frontend);
      }).length,
    );

    for (const note of notes) {
      const twoPercentAbove: number = Math.ceil(
        (bytes(note[1]!) * 1.02) / 1024,
      );
      const ceiling: number = Number(note[4]);
      const later: string = note[3]!.trim();
      const raised: RegExpMatchArray | null = later.match(RAISED_SINCE);

      // ee/'s UI adds to every page of these frontends.
      expect(bytes(note[2]!)).toBeGreaterThan(0);

      if (raised) {
        expect(ceiling).toBe(Math.ceil((bytes(raised[1]!) * 1.02) / 1024));
        continue;
      }

      expect(ceiling).toBeLessThanOrEqual(twoPercentAbove);
      // A later change's note between it and the ceiling may lower it further.
      if (later.length === 0) {
        expect(ceiling).toBe(twoPercentAbove);
      }
    }

    // The Dashboard's languages, held by the heaviest.
    const languages: RegExpMatchArray | null = source.match(
      /\/\/ 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it \(ONEUPTIME_EDITION=enterprise, #13475\): [\d,]+ \([^)]+\) to ([\d,]+) bytes \([^)]+\), [^\n]*; plain http's gzip counts up to [\d,]+ \([^)]+\)\. The ceiling about 2% above the heaviest\.\n(?:\s*\/\/ [^\n]*\n)*\s*enterpriseCeiling: (\d+) \* KIB,/,
    );

    expect(languages).not.toBeNull();
    // About 2% above the heaviest that day, or lower since.
    expect(Number(languages![2])).toBeLessThanOrEqual(
      Math.ceil((bytes(languages![1]!) * 1.02) / 1024),
    );
  });

  test("a build is the Enterprise Edition's where it bundled a module of ee/, and not where it bundled the Community stub", () => {
    const folder: string = path.join(
      "/repository",
      "packages",
      "App",
      "FeatureSet",
      "Dashboard",
    );
    const ee: string = path.join("/repository", "ee");
    const build: (inputs: Array<string>) => {
      inputs: Record<string, unknown>;
    } = (inputs: Array<string>): { inputs: Record<string, unknown> } => {
      return {
        inputs: Object.fromEntries(
          inputs.map((input: string): [string, unknown] => {
            return [input, { bytes: 1 }];
          }),
        ),
      };
    };

    expect(
      Budgets.isEnterpriseBuild(
        build(["src/Index.tsx", "../../../../ee/Dashboard/Index.tsx"]),
        folder,
        ee,
      ),
    ).toBe(true);
    expect(
      Budgets.isEnterpriseBuild(
        build(["src/Index.tsx", "src/Enterprise/CommunityPlugins.ts"]),
        folder,
        ee,
      ),
    ).toBe(false);
    // A package's own folder named ee is not the Enterprise Edition.
    expect(
      Budgets.isEnterpriseBuild(
        build(["../../../Common/node_modules/some-package/ee/index.js"]),
        folder,
        ee,
      ),
    ).toBe(false);
  });

  test("a page and a frontend's languages built as the Enterprise Edition are held to their Enterprise ceilings, and say so; one without fails the run, naming it", () => {
    const page: Page = {
      frontend: "Dashboard",
      page: "a project's home (/dashboard/:projectId/home)",
      ceiling: 1000 * 1024,
      enterpriseCeiling: 1010 * 1024,
    };
    const enterprisePage: Page = Budgets.asEnterpriseEdition(page);

    expect(enterprisePage.ceiling).toBe(1010 * 1024);
    expect(enterprisePage.page).toBe(
      "a project's home (/dashboard/:projectId/home), Enterprise Edition",
    );
    expect(enterprisePage.frontend).toBe("Dashboard");

    const cores: LanguageCores = Budgets.asEnterpriseEdition(
      Budgets.LANGUAGE_CORES[0]!,
    );

    expect(cores.ceiling).toBe(Budgets.LANGUAGE_CORES[0]!.enterpriseCeiling);
    expect(cores.frontend).toBe("Dashboard (Enterprise Edition)");
    expect(cores.locales).toBe(Budgets.LANGUAGE_CORES[0]!.locales);

    expect(() => {
      return Budgets.asEnterpriseEdition({
        ...page,
        enterpriseCeiling: undefined,
      });
    }).toThrow(
      "Dashboard a project's home (/dashboard/:projectId/home) was built as the Enterprise Edition, and has no enterpriseCeiling",
    );

    // Its line, as the run prints it, says it is the Enterprise Edition's, against its own ceiling.
    const metafile: unknown = {
      outputs: {
        "public/dist/Index.js": {
          entryPoint: "src/Index.tsx",
          imports: [],
          inputs: { "src/Index.tsx": { bytesInOutput: 4000 } },
        },
      },
    };
    const measured: Measured = Budgets.measurePage(
      metafile,
      enterprisePage,
      (): Sent => {
        return { brotli: 2048, gzip: 3072 };
      },
    );

    expect(Budgets.describe(measured)).toBe(
      "Dashboard a project's home (/dashboard/:projectId/home), Enterprise Edition: 2.0 KiB as brotli over https (3.0 KiB as gzip over plain http) in 1 files (the entry, Index.js, 2.0 KiB of it), ceiling 1010.0 KiB, 1008.0 KiB under it",
    );
  });

  test("a run that asks for the Enterprise Edition builds the frontends that have one, alone; any other builds every frontend", () => {
    expect(Budgets.frontendsToBuild("enterprise")).toEqual([
      "Dashboard",
      "AdminDashboard",
    ]);

    for (const edition of ["auto", "community"]) {
      expect([edition, Budgets.frontendsToBuild(edition)]).toEqual([
        edition,
        Budgets.FRONTENDS,
      ]);
    }
  });
});
