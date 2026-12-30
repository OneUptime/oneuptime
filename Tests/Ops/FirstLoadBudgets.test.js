"use strict";

/**
 * packages/Common/Scripts/first-load-budgets.js - what a visitor downloads
 * before a public page can draw, held to a ceiling per page (issue #5608).
 *
 * A Lighthouse performance score on a pull request moves with the speed of
 * the runner, so the public frontends are held to bytes instead: what a
 * browser is sent over https for the frontend's entry, the page's own chunk
 * and everything they import statically - the brotli the build wrote beside
 * each (#12520), where the ingress used to gzip them at level 5. The script
 * builds each frontend and measures it; these tests feed its functions
 * metafiles shaped like esbuild's, and hold the Compile workflow to running
 * it where the frontends are installed.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const yaml = require("js-yaml");

const {
  ENTERPRISE_FRONTENDS,
  FRONTENDS,
  INGRESS_GZIP_LEVEL,
  INGRESS_GZIP_MIN_BYTES,
  PAGES,
  WARNING_HEADROOM_SHARE,
  describe: describeResult,
  describePrivateKeyText,
  describeSingleCopies,
  escapeAnnotation,
  firstLoadOutputs,
  heaviest,
  measurePage,
  outputFor,
  report,
  sentBytes,
  singleCopies,
  warnNearCeiling,
  weightKey,
} = require("../../packages/Common/Scripts/first-load-budgets.js");
const { seededRandom } = require("./Utils/SeededRandom");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const FEATURE_SETS = path.join(REPO_ROOT, "packages", "App", "FeatureSet");
const COMPILE_WORKFLOW = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "compile.yml",
);
const SCRIPT = "packages/Common/Scripts/first-load-budgets.js";
const NGINX_CONFIG = path.join(
  REPO_ROOT,
  "packages",
  "Nginx",
  "default.conf.template",
);

function output(data) {
  return {
    bytes: data.bytes || 100,
    inputs: data.inputs || {},
    imports: data.imports || [],
    exports: [],
    ...(data.entryPoint ? { entryPoint: data.entryPoint } : {}),
  };
}

function statically(file) {
  return { path: file, kind: "import-statement" };
}

function dynamically(file) {
  return { path: file, kind: "dynamic-import" };
}

/*
 * A frontend's build: an entry with a shared chunk and a lazily loaded
 * route, which has a chunk of its own, and another route nobody visits.
 */
const METAFILE = {
  inputs: {},
  outputs: {
    "public/dist/Index.js": output({
      entryPoint: "src/Index.tsx",
      imports: [
        statically("public/dist/chunk-SHARED.js"),
        dynamically("public/dist/Login-AAAA.js"),
        dynamically("public/dist/Register-BBBB.js"),
        {
          path: "react-native-sqlite-storage",
          kind: "import-statement",
          external: true,
        },
      ],
      inputs: {
        "src/Index.tsx": { bytesInOutput: 300 },
        "node_modules/react-dom/cjs/react-dom.production.min.js": {
          bytesInOutput: 4000,
        },
      },
    }),
    "public/dist/chunk-SHARED.js": output({
      imports: [statically("public/dist/Index.js")],
      inputs: {
        "../../../Common/UI/Components/Button/Button.tsx": {
          bytesInOutput: 2000,
        },
        "../../../Common/node_modules/moment-timezone/index.js": {
          bytesInOutput: 9000,
        },
      },
    }),
    "public/dist/Login-AAAA.js": output({
      entryPoint: "src/Pages/Login.tsx",
      imports: [
        statically("public/dist/chunk-SHARED.js"),
        statically("public/dist/chunk-LOGIN.js"),
        dynamically("public/dist/MarkdownViewer-CCCC.js"),
      ],
      inputs: { "src/Pages/Login.tsx": { bytesInOutput: 700 } },
    }),
    "public/dist/chunk-LOGIN.js": output({
      inputs: {
        "../../../Common/node_modules/@scope/form/node_modules/inner/index.js":
          {
            bytesInOutput: 1500,
          },
      },
    }),
    "public/dist/Register-BBBB.js": output({
      entryPoint: "src/Pages/Register.tsx",
      inputs: { "src/Pages/Register.tsx": { bytesInOutput: 800 } },
    }),
    "public/dist/MarkdownViewer-CCCC.js": output({
      entryPoint:
        "../../../Common/UI/Components/Markdown.tsx/MarkdownViewer.tsx",
      inputs: {
        "../../../Common/node_modules/katex/katex.mjs": {
          bytesInOutput: 99999,
        },
      },
    }),
  },
};

// Each output's contents: text that compresses to a known size.
function contentsOf(file) {
  return Buffer.from(`${file}\n`.repeat(METAFILE.outputs[file].bytes));
}

/*
 * What the build writes beside an output it compresses
 * (Common/UI/esbuild-precompress.js, #12392): its brotli, and its gzip at
 * level 9.
 */
function writtenBeside(contents) {
  const encoded = {
    br: zlib.brotliCompressSync(contents).length,
    gzip: zlib.gzipSync(contents, { level: 9 }).length,
  };

  return (encoding) => {
    return encoded[encoding];
  };
}

// An output as a browser is sent it (sentBytes), from what the build wrote beside it.
function sentOf(file) {
  const contents = contentsOf(file);

  return sentBytes(contents, writtenBeside(contents));
}

/*
 * Each output as 64 KiB that gzip cannot shrink, the same every run: a page
 * large enough that 1% of its ceiling is hundreds of bytes. The bytes are
 * SHA-256 digests of the file's name and a block number, one after another:
 * no generator of the test's own (SeededRandomGuard), and a .js suite with
 * no transform cannot import Tests/Helpers/SeededRandom.ts.
 */
function largeContentsOf(file) {
  const blocks = [];

  for (let block = 0; block < (64 * 1024) / 32; block++) {
    blocks.push(
      crypto.createHash("sha256").update(`${file}\n${block}`).digest(),
    );
  }

  return Buffer.concat(blocks);
}

describe("the outputs a page loads first", () => {
  test("are the entry, the page's chunk and what they import statically, transitively", () => {
    expect(
      firstLoadOutputs(METAFILE, [
        "public/dist/Index.js",
        "public/dist/Login-AAAA.js",
      ]),
    ).toEqual([
      "public/dist/Index.js",
      "public/dist/Login-AAAA.js",
      "public/dist/chunk-LOGIN.js",
      "public/dist/chunk-SHARED.js",
    ]);
  });

  test("leave out lazily loaded chunks, other pages' chunks and external imports, and survive a cycle", () => {
    const loaded = firstLoadOutputs(METAFILE, ["public/dist/Index.js"]);

    expect(loaded).toEqual([
      "public/dist/Index.js",
      "public/dist/chunk-SHARED.js",
    ]);
    expect(loaded).not.toContain("public/dist/MarkdownViewer-CCCC.js");
  });

  test("are the entry and what it imports statically for a page with no route, which its entry draws (#12415)", () => {
    const result = measurePage(
      METAFILE,
      {
        frontend: "Dashboard",
        page: "a project's home (/dashboard/:projectId/home)",
        ceiling: 1024 * 1024,
      },
      sentOf,
    );

    expect(result.outputs).toEqual([
      "public/dist/Index.js",
      "public/dist/chunk-SHARED.js",
    ]);
    expect(result.bytes).toBe(
      sentOf("public/dist/Index.js").brotli +
        sentOf("public/dist/chunk-SHARED.js").brotli,
    );
  });

  test("are found from a page's source file, and a page that moved says what to do", () => {
    expect(outputFor(METAFILE, "src/Pages/Register.tsx")).toBe(
      "public/dist/Register-BBBB.js",
    );
    expect(() => {
      return outputFor(METAFILE, "src/Pages/SignIn.tsx");
    }).toThrow(
      "No output was built from src/Pages/SignIn.tsx: has it moved? Update PAGES in first-load-budgets.js.",
    );
  });
});

describe("a page's measure", () => {
  const page = {
    frontend: "Accounts",
    page: "sign-in (/accounts/login)",
    route: "src/Pages/Login.tsx",
  };
  const loaded = [
    "public/dist/Index.js",
    "public/dist/Login-AAAA.js",
    "public/dist/chunk-LOGIN.js",
    "public/dist/chunk-SHARED.js",
  ];
  const bytes = loaded.reduce((sum, file) => {
    return sum + sentOf(file).brotli;
  }, 0);
  const gzipBytes = loaded.reduce((sum, file) => {
    return sum + sentOf(file).gzip;
  }, 0);

  test("is what a browser is sent over https for every file it loads first, the build's brotli, with the gzip sent over plain http beside it", () => {
    const result = measurePage(METAFILE, { ...page, ceiling: bytes }, sentOf);

    expect(result).toEqual({
      ...page,
      ceiling: bytes,
      outputs: loaded,
      // Its entry, told apart (#12415): the file every page of its frontend waits for.
      entry: {
        name: "Index.js",
        bytes: sentOf("public/dist/Index.js").brotli,
        gzipBytes: sentOf("public/dist/Index.js").gzip,
      },
      // Measured without its <head> (headAssets, #12407): its scripts alone.
      head: { assets: [], inPlaceOf: null },
      scriptBytes: bytes,
      headBytes: 0,
      bytes,
      gzipBytes,
      over: false,
      headroom: 0,
      nearCeiling: true,
      heaviest: [],
      // What it loads of the modules it leaves out: none it names (#12645).
      leftOutLoaded: [],
    });
    // The ceiling holds the brotli, which is less (#12520).
    expect(bytes).toBeLessThan(gzipBytes);
  });

  test("counts a file as the App sends it: its brotli over https, else its gzip; over plain http its gzip", () => {
    const contents = contentsOf("public/dist/Index.js");

    expect(
      sentBytes(contents, (encoding) => {
        return encoding === "br" ? 300 : 400;
      }),
    ).toEqual({ brotli: 300, gzip: 400 });

    // A gzip alone goes to a browser that takes brotli too.
    expect(
      sentBytes(contents, (encoding) => {
        return encoding === "gzip" ? 400 : null;
      }),
    ).toEqual({ brotli: 400, gzip: 400 });
  });

  test("counts a file the build wrote no encoding for as the ingress sends it: gzipped at level 5 from 1,000 bytes on, as it is under that", () => {
    const short = Buffer.from("const a = 1;\n".repeat(77)).subarray(0, 999);
    const long = Buffer.from("const a = 1;\n".repeat(77)).subarray(0, 1000);
    const asTheIngressGzipsIt = zlib.gzipSync(long, { level: 5 }).length;

    expect(sentBytes(short)).toEqual({ brotli: 999, gzip: 999 });
    expect(sentBytes(long)).toEqual({
      brotli: asTheIngressGzipsIt,
      gzip: asTheIngressGzipsIt,
    });
    expect(asTheIngressGzipsIt).toBeLessThan(1000);
  });

  test("counts the ingress as nginx is configured: every server's gzip level and least length", () => {
    const config = fs.readFileSync(NGINX_CONFIG, "utf8");
    const values = (directive) => {
      return Array.from(
        config.matchAll(new RegExp(`^\\s*${directive}\\s+(\\d+);`, "gm")),
      ).map((match) => {
        return Number(match[1]);
      });
    };

    expect(values("gzip_comp_level").length).toBeGreaterThan(0);
    expect(new Set(values("gzip_comp_level"))).toEqual(
      new Set([INGRESS_GZIP_LEVEL]),
    );
    expect(values("gzip_min_length")).toHaveLength(
      values("gzip_comp_level").length,
    );
    expect(new Set(values("gzip_min_length"))).toEqual(
      new Set([INGRESS_GZIP_MIN_BYTES]),
    );
  });

  test("adds what its <head> loads before it can draw to its scripts, held to the ceiling together", () => {
    const head = {
      assets: [
        { name: "tailwind-0123456789AB.css", bytes: 300, gzipBytes: 350 },
      ],
      inPlaceOf: {
        name: "Tailwind's runtime",
        bytes: 105218,
        gzipBytes: 131806,
      },
    };
    const result = measurePage(
      METAFILE,
      { ...page, ceiling: bytes + 299 },
      sentOf,
      head,
    );

    expect(result.outputs).toEqual(loaded);
    expect(result.head).toEqual(head);
    expect(result.scriptBytes).toBe(bytes);
    expect(result.headBytes).toBe(300);
    expect(result.bytes).toBe(bytes + 300);
    expect(result.gzipBytes).toBe(gzipBytes + 350);
    expect(result.over).toBe(true);
    expect(result.headroom).toBe(-1);
  });

  test("says what is left under the ceiling, and whether that is less than 1% of it", () => {
    expect(WARNING_HEADROOM_SHARE).toBe(0.01);

    const at = (ceiling) => {
      return measurePage(METAFILE, { ...page, ceiling }, (file) => {
        return sentBytes(largeContentsOf(file));
      });
    };
    const large = at(1).bytes;

    // Half the ceiling left, and 2% of it: not close.
    expect(at(large * 2)).toMatchObject({
      headroom: large,
      nearCeiling: false,
    });
    expect(at(Math.floor(large / 0.98)).nearCeiling).toBe(false);

    // Half a per cent of it left: close, and still under it.
    expect(at(Math.ceil(large / 0.995))).toMatchObject({
      over: false,
      nearCeiling: true,
    });

    // Exactly at the ceiling: nothing left, and not over it.
    expect(at(large)).toMatchObject({
      headroom: 0,
      over: false,
      nearCeiling: true,
    });

    // Over it: a failure, not a warning.
    expect(at(large - 1)).toMatchObject({
      headroom: -1,
      over: true,
      nearCeiling: false,
    });
  });

  test("over its ceiling, names the packages and folders that weigh the most in it", () => {
    const result = measurePage(
      METAFILE,
      { ...page, ceiling: bytes - 1 },
      sentOf,
    );

    expect(result.over).toBe(true);
    expect(result.heaviest).toEqual([
      { name: "moment-timezone", bytes: 9000 },
      { name: "react-dom", bytes: 4000 },
      { name: "../../../Common/UI", bytes: 2000 },
      { name: "inner", bytes: 1500 },
      { name: "src/Pages", bytes: 700 },
      { name: "src", bytes: 300 },
    ]);
  });

  test("reads as one line under its ceiling, and says what to do over it", () => {
    const under = measurePage(
      METAFILE,
      { ...page, ceiling: 10 * 1024 },
      sentOf,
    );

    expect(
      describeResult({
        ...under,
        bytes: 2048,
        gzipBytes: 2560,
        headroom: 8 * 1024,
        outputs: loaded,
        entry: { name: "Index-0123ABCD.js", bytes: 512, gzipBytes: 640 },
      }),
    ).toBe(
      "Accounts sign-in (/accounts/login): 2.0 KiB as brotli over https (2.5 KiB as gzip over plain http) in 4 files (the entry, Index-0123ABCD.js, 0.5 KiB of it), ceiling 10.0 KiB, 8.0 KiB under it",
    );

    // Over a ceiling of one byte, read as 1.5 KiB against 1 KiB.
    const over = measurePage(METAFILE, { ...page, ceiling: 1 }, sentOf);
    const lines = describeResult({
      ...over,
      bytes: 1536,
      gzipBytes: 2048,
      ceiling: 1024,
      entry: { name: "Index-0123ABCD.js", bytes: 1024, gzipBytes: 1280 },
    }).split("\n");

    expect(lines[0]).toBe(
      "Accounts sign-in (/accounts/login): 1.5 KiB as brotli over https (2.0 KiB as gzip over plain http) in 4 files (the entry, Index-0123ABCD.js, 1.0 KiB of it), ceiling 1.0 KiB - OVER by 0.5 KiB.",
    );
    expect(lines[1]).toBe(
      "  The heaviest packages and folders in it (before compression):",
    );
    expect(lines[2]).toBe("         8.8 KiB  moment-timezone");
    expect(lines[lines.length - 1]).toMatch(
      /import\(\) it where it is used\), or raise the ceiling in packages\/Common\/Scripts\/first-load-budgets\.js, saying when and why\.$/,
    );
  });
});

describe("a page close to its ceiling", () => {
  // As measurePage reads a page: what report and the warning are handed.
  const result = (overrides) => {
    return {
      frontend: "Accounts",
      page: "sign-up (/accounts/register)",
      route: "src/Pages/Register.tsx",
      ceiling: 770 * 1024,
      outputs: ["public/dist/Index.js"],
      heaviest: [],
      ...overrides,
    };
  };

  const near = result({
    bytes: 768 * 1024,
    gzipBytes: 930 * 1024,
    headroom: 2 * 1024,
    over: false,
    nearCeiling: true,
  });
  const roomy = result({
    page: "sign-in (/accounts/login)",
    bytes: 700 * 1024,
    gzipBytes: 800 * 1024,
    headroom: 70 * 1024,
    over: false,
    nearCeiling: false,
  });
  const over = result({
    frontend: "StatusPage",
    page: "a status page",
    bytes: 771 * 1024,
    gzipBytes: 940 * 1024,
    headroom: -1024,
    over: true,
    nearCeiling: false,
    heaviest: [{ name: "moment-timezone", bytes: 9000 }],
  });

  test("warns as a GitHub annotation, saying what is left and what to do", () => {
    expect(warnNearCeiling(near)).toBe(
      "::warning title=First-load budget::Accounts sign-up (/accounts/register) is 2.0 KiB under its ceiling of 770.0 KiB, less than 1%25 of it: the next change that adds to what it loads first fails the Compile workflow. Keep what the page does not draw out of its static imports (import() it where it is used), as packages/Common/Scripts/first-load-budgets.js says beside its ceiling.",
    );
  });

  test("escapes what a workflow command would read as its own: a per cent sign and a line break", () => {
    expect(escapeAnnotation("1% of it\r\nleft, 100%")).toBe(
      "1%25 of it%0D%0Aleft, 100%25",
    );
    expect(escapeAnnotation("nothing to escape")).toBe("nothing to escape");
  });

  test("the run prints a line for each page, then a warning for each page close to its ceiling, and passes", () => {
    expect(report([roomy, near])).toEqual({
      lines: [
        describeResult(roomy),
        describeResult(near),
        warnNearCeiling(near),
      ],
      failed: false,
    });
  });

  test("a page over its ceiling fails the run, and is not warned of besides", () => {
    const run = report([near, over]);

    expect(run.failed).toBe(true);
    expect(run.lines).toEqual([
      describeResult(near),
      describeResult(over),
      warnNearCeiling(near),
    ]);
    expect(run.lines[1]).toContain("OVER by 1.0 KiB.");
  });

  test("pages with room to spare print their lines alone", () => {
    expect(report([roomy])).toEqual({
      lines: [describeResult(roomy)],
      failed: false,
    });
    expect(describeResult(roomy)).toBe(
      "Accounts sign-in (/accounts/login): 700.0 KiB as brotli over https (800.0 KiB as gzip over plain http) in 1 files, ceiling 770.0 KiB, 70.0 KiB under it",
    );
  });
});

describe("what an input weighs toward", () => {
  test.each([
    ["node_modules/react-dom/cjs/react-dom.production.min.js", "react-dom"],
    ["../../../Common/node_modules/@scope/pkg/dist/index.js", "@scope/pkg"],
    [
      "../../../Common/node_modules/outer/node_modules/@scope/inner/index.js",
      "@scope/inner",
    ],
    ["../../../Common/UI/Components/Button/Button.tsx", "../../../Common/UI"],
    ["../Dashboard/src/Components/Chart.tsx", "../Dashboard/src"],
    ["src/Pages/Login.tsx", "src/Pages"],
    ["src/Index.tsx", "src"],
    ["<runtime>", "<runtime>"],
  ])("%s weighs toward %s", (input, key) => {
    expect(weightKey(input)).toBe(key);
  });

  test("the heaviest are counted across every output, heaviest first, ties by name", () => {
    expect(
      heaviest(
        {
          outputs: {
            a: output({
              inputs: {
                "node_modules/b/x.js": { bytesInOutput: 5 },
                "node_modules/a/x.js": { bytesInOutput: 5 },
              },
            }),
            c: output({
              inputs: { "node_modules/c/x.js": { bytesInOutput: 3 } },
            }),
            d: output({
              inputs: { "node_modules/c/y.js": { bytesInOutput: 4 } },
            }),
          },
        },
        ["a", "c", "d"],
        2,
      ),
    ).toEqual([
      { name: "c", bytes: 7 },
      { name: "a", bytes: 5 },
    ]);
  });
});

/*
 * Each frontend's bundle holds one copy of each package its code imports
 * (issue #9335): a public dashboard carried recharts twice, Common's copy
 * for Common's charts and the Dashboard's for its widgets.
 */
describe("a frontend's copies of a package", () => {
  // A public dashboard's build, with recharts and @babel/runtime twice.
  const TWICE = {
    inputs: {
      "../../../Common/UI/Components/Charts/ChartLibrary/LineChart/LineChart.tsx":
        {
          imports: [
            { path: "../../../Common/node_modules/recharts/es6/index.js" },
          ],
        },
      "../Dashboard/src/Components/Dashboard/Components/DashboardLogChartComponent.tsx":
        {
          imports: [
            { path: "../Dashboard/node_modules/recharts/es6/index.js" },
          ],
        },
      "../Dashboard/node_modules/jspdf/dist/jspdf.es.min.js": {
        imports: [
          {
            path: "../Dashboard/node_modules/@babel/runtime/helpers/esm/typeof.js",
          },
        ],
      },
      "../../../Common/node_modules/react-big-calendar/dist/index.js": {
        imports: [
          {
            path: "../../../Common/node_modules/@babel/runtime/helpers/esm/extends.js",
          },
        ],
      },
    },
    outputs: {
      "public/dist/Index.js": output({
        inputs: {
          "../../../Common/node_modules/recharts/es6/index.js": {
            bytesInOutput: 291942,
          },
          "../Dashboard/node_modules/recharts/es6/index.js": {
            bytesInOutput: 291430,
          },
          "../Dashboard/node_modules/@babel/runtime/helpers/esm/typeof.js": {
            bytesInOutput: 2355,
          },
          "../../../Common/node_modules/@babel/runtime/helpers/esm/extends.js":
            { bytesInOutput: 6042 },
        },
      }),
    },
  };

  // As the run reads them, from each install's package.json.
  const VERSIONS = {
    "../../../Common/node_modules recharts": "3.8.1",
    "../Dashboard/node_modules recharts": "3.9.0",
    "../../../Common/node_modules @babel/runtime": "7.28.4",
    "../Dashboard/node_modules @babel/runtime": "7.29.2",
  };

  const versionOf = (install, name) => {
    return VERSIONS[`${install} ${name}`] || null;
  };

  const twice = singleCopies("PublicDashboard", TWICE, versionOf);
  const once = singleCopies(
    "Accounts",
    {
      inputs: {},
      outputs: {
        "public/dist/Index.js": output({
          inputs: {
            "../../../Common/node_modules/recharts/es6/index.js": {
              bytesInOutput: 291942,
            },
          },
        }),
      },
    },
    versionOf,
  );

  test("are each package from two installs, and whether its own code imports it from more than one, with each copy's version", () => {
    expect(twice.frontend).toBe("PublicDashboard");
    expect(twice.twice).toEqual([
      {
        name: "recharts",
        installs: [
          {
            install: "../../../Common/node_modules",
            bytes: 291942,
            importedByOwnCode: true,
            version: "3.8.1",
          },
          {
            install: "../Dashboard/node_modules",
            bytes: 291430,
            importedByOwnCode: true,
            version: "3.9.0",
          },
        ],
      },
    ]);
    expect(
      twice.alsoTwice.map((bundled) => {
        return bundled.name;
      }),
    ).toEqual(["@babel/runtime"]);
    expect(once).toEqual({ frontend: "Accounts", twice: [], alsoTwice: [] });
  });

  test("a package its code imports from two installs reads as a failure that says what to do", () => {
    const lines = describeSingleCopies(twice);

    expect(lines).toHaveLength(2);
    expect(lines[0].split("\n")[0]).toBe(
      "PublicDashboard bundles recharts twice, and its own code imports it from more than one install: 3.8.1 (285.1 KiB) from ../../../Common/node_modules and 3.9.0 (284.6 KiB) from ../Dashboard/node_modules, before gzip.",
    );
    expect(lines[0].split("\n")[1]).toContain(
      "Run npm update recharts where the copy is older, so one version serves both",
    );
    expect(lines[0]).toContain("packages/Common/UI/esbuild-single-copy.js");
    // A second copy only a package brings is listed, not failed.
    expect(lines[1]).toBe(
      "  Packages of its own install also bring a second copy of @babel/runtime: 7.28.4 (5.9 KiB) from ../../../Common/node_modules and 7.29.2 (2.3 KiB) from ../Dashboard/node_modules.",
    );
  });

  test("one copy of each reads as one line, and a copy whose version cannot be read is named without one", () => {
    expect(describeSingleCopies(once)).toEqual([
      "Accounts bundles one copy of each package its code imports.",
    ]);

    const unversioned = singleCopies("PublicDashboard", TWICE);

    expect(describeSingleCopies(unversioned)[0].split("\n")[0]).toBe(
      "PublicDashboard bundles recharts twice, and its own code imports it from more than one install: (285.1 KiB) from ../../../Common/node_modules and (284.6 KiB) from ../Dashboard/node_modules, before gzip.",
    );
  });

  test("three copies read as three times", () => {
    const thrice = singleCopies("PublicDashboard", {
      inputs: {
        "src/A.tsx": {
          imports: [{ path: "node_modules/use-async-effect/index.js" }],
        },
        "../Dashboard/src/B.tsx": {
          imports: [
            { path: "../Dashboard/node_modules/use-async-effect/index.js" },
          ],
        },
      },
      outputs: {
        "public/dist/Index.js": output({
          inputs: {
            "node_modules/use-async-effect/index.js": { bytesInOutput: 300 },
            "../Dashboard/node_modules/use-async-effect/index.js": {
              bytesInOutput: 300,
            },
            "../../../Common/node_modules/use-async-effect/index.js": {
              bytesInOutput: 300,
            },
          },
        }),
      },
    });

    expect(thrice.twice).toHaveLength(1);
    expect(describeSingleCopies(thrice)[0]).toMatch(
      /^PublicDashboard bundles use-async-effect 3 times, /,
    );
  });

  test("the run fails on a package a frontend's code imports twice, after the pages' lines, and not on a second copy a package brings", () => {
    const page = {
      frontend: "PublicDashboard",
      page: "a public dashboard",
      route: "src/Pages/AllPages.tsx",
      ceiling: 1310 * 1024,
      bytes: 1200 * 1024,
      headroom: 110 * 1024,
      outputs: ["public/dist/Index.js"],
      over: false,
      nearCeiling: false,
      heaviest: [],
    };
    const onlyAPackagesCopy = { ...twice, twice: [] };

    expect(report([page], [twice, once])).toEqual({
      lines: [
        describeResult(page),
        ...describeSingleCopies(twice),
        ...describeSingleCopies(once),
      ],
      failed: true,
    });
    expect(report([page], [onlyAPackagesCopy, once]).failed).toBe(false);
    expect(report([page], [once])).toEqual({
      lines: [describeResult(page), ...describeSingleCopies(once)],
      failed: false,
    });
  });
});

/*
 * A company's security gateway cut the words "PRIVATE KEY" out of the script
 * the Hosts and Networks pages load, with the code beside them, and the pages
 * stopped (#21995): the build escapes them (Common/UI/esbuild-private-key-text.js),
 * and the run reads every script it built for them.
 */
describe("the words of a private key in a frontend's scripts", () => {
  const none = { frontend: "Accounts", scripts: [] };
  const spelled = {
    frontend: "Dashboard",
    scripts: ["HostRoutes-2K6ICHE4.js", "chunk-FJZRT6G2.js"],
  };

  test("read as one line where no script spells them", () => {
    expect(describePrivateKeyText(none)).toBe(
      "No script of Accounts holds what a security gateway takes for a private key.",
    );
  });

  test("read as a failure that names the scripts and says what to do where one does", () => {
    const [found, fix] = describePrivateKeyText(spelled).split("\n");

    expect(found).toBe(
      `Dashboard's build spells "PRIVATE KEY" in 2 scripts: HostRoutes-2K6ICHE4.js, chunk-FJZRT6G2.js.`,
    );
    expect(fix).toContain("createPrivateKeyTextPlugin");
    expect(fix).toContain("#21995");
    expect(
      describePrivateKeyText({ ...spelled, scripts: ["chunk-FJZRT6G2.js"] }),
    ).toMatch(/^Dashboard's build spells "PRIVATE KEY" in a script: chunk-/);
  });

  test("fail the run, after everything else it says", () => {
    expect(report([], [], [], [none])).toEqual({
      lines: [describePrivateKeyText(none)],
      failed: false,
    });
    expect(report([], [], [], [none, spelled])).toEqual({
      lines: [describePrivateKeyText(none), describePrivateKeyText(spelled)],
      failed: true,
    });
  });
});

describe("the frontends the run checks for their copies", () => {
  test("are every frontend built from the shared esbuild config, the pages' among them", () => {
    const sharedConfig = fs
      .readdirSync(FEATURE_SETS)
      .filter((frontend) => {
        const config = path.join(FEATURE_SETS, frontend, "esbuild.config.js");

        return (
          fs.existsSync(config) &&
          /require\("Common\/UI\/esbuild-config"\)/.test(
            fs.readFileSync(config, "utf8"),
          )
        );
      })
      .sort();

    expect([...FRONTENDS].sort()).toEqual(sharedConfig);
    expect(FRONTENDS).toEqual(
      expect.arrayContaining(
        PAGES.map((page) => {
          return page.frontend;
        }),
      ),
    );
  });
});

describe("the pages the budget holds", () => {
  test("are the public frontends' sign-in and sign-up, a status page and a public dashboard, a project's home, monitors, a new monitor and a monitor's criteria, and the Admin Dashboard's Users and OneUptime Health, where /admin lands (#12415, #12633)", () => {
    expect(
      PAGES.map((page) => {
        // A page a route of another page loads names each route on the way (#12633).
        const route = [].concat(page.route || []).join(" -> ");

        return `${page.frontend} ${route || "(its entry)"}`;
      }),
    ).toEqual([
      "Accounts src/Pages/Login.tsx",
      "Accounts src/Pages/Register.tsx",
      "StatusPage src/Pages/Overview/Overview.tsx",
      // The board itself, which App.tsx loads as a page of its own (#22197).
      "PublicDashboard src/Pages/DashboardView/DashboardViewPage.tsx",
      // Home, which the entry drew, with every page, until #22229.
      "Dashboard src/Pages/Home/Home.tsx",
      // The list, which App.tsx loads as a page of its own (#12722).
      "Dashboard src/Pages/Monitor/Monitors.tsx",
      "Dashboard src/Routes/MonitorsRoutes.tsx -> src/Pages/Monitor/Create.tsx",
      "Dashboard src/Routes/MonitorsRoutes.tsx -> src/Pages/Monitor/View/Criteria.tsx",
      // Init, which /admin opens on, then the page it sends a master admin to.
      "AdminDashboard src/Pages/Init/Init.tsx -> src/Pages/Users/Index.tsx",
      "AdminDashboard src/Pages/Init/Init.tsx -> src/Pages/Health/Index.tsx",
    ]);
  });

  /*
   * A page measured with its route's file is loaded lazily: were it
   * imported statically, it would have no file of its own, and the run
   * would stop on it. Home was until #22229, and every page loaded it.
   */
  test("the Dashboard loads a project's home, the monitors' list and the monitors' routes when each is asked for: src/App.tsx imports none of them statically", () => {
    const app = fs.readFileSync(
      path.join(FEATURE_SETS, "Dashboard", "src", "App.tsx"),
      "utf8",
    );

    expect(app).not.toMatch(
      /^import [^\n]* from "\.\/(?:Pages\/Home\/Home|Pages\/Monitor\/Monitors|Routes\/MonitorsRoutes)"/m,
    );
    // Home, which is fetched before it is opened, and so is no lazy() (#22229).
    expect(app).toMatch(
      /^const homePage: LazyLibrary<HomePage> = new LazyLibrary<HomePage>\(\n[^;]*withLocaleArea\(\n\s+"\.\/Pages\/Home\/Home",\n\s+\(\) => \{\n\s+return import\("\.\/Pages\/Home\/Home"\);/m,
    );
    // The monitors' list, and the routes a new monitor and a monitor's tabs load, each lazily (#12722).
    expect(app).toMatch(
      /^const MonitorsList: LazyRoutes = lazy\(\(\) => \{\n\s+return withLocaleArea\("\.\/Pages\/Monitor\/Monitors", \(\) => \{\n\s+return import\("\.\/Pages\/Monitor\/Monitors"\);/m,
    );
    expect(app).toMatch(
      /\{\n\s+return withLocaleArea\("\.\/Routes\/MonitorsRoutes", \(\) => \{\n\s+return import\("\.\/Routes\/MonitorsRoutes"\);/m,
    );
    expect(app).toMatch(
      /^const MonitorsRoutes: LazyRoutes = lazy\(loadMonitorsRoutes\);$/m,
    );
  });

  /*
   * Until 18.5.0 the Admin Dashboard's entry drew every page, and its one
   * line held them all together, until OneUptime Health's and Settings' new
   * pages took it over its ceiling. Each page loads when it is first opened
   * now, and the lines hold the pages /admin lands on: Init and the page.
   */
  test("the Admin Dashboard loads every page when it is first opened, Init, Users and OneUptime Health among them: src/App.tsx imports none statically", () => {
    const app = fs.readFileSync(
      path.join(FEATURE_SETS, "AdminDashboard", "src", "App.tsx"),
      "utf8",
    );

    expect(app).not.toMatch(/^import [^\n]* from "\.\/Pages\//m);

    for (const [name, page] of [
      ["Init", "./Pages/Init/Init"],
      ["Users", "./Pages/Users/Index"],
      ["Health", "./Pages/Health/Index"],
    ]) {
      expect(app).toContain(
        `const ${name}: LazyPage = lazy(() => {\n  return import("${page}");\n});`,
      );
    }

    // What a page draws while its file loads: the frame stays, a skeleton in the page's place.
    expect(app).toMatch(/<Suspense fallback=\{<PageSkeleton \/>\}>\s*<Routes>/);
  });

  test.each(PAGES.map((page) => [`${page.frontend} ${page.page}`, page]))(
    "%s: its route, where it has one, is a file in its frontend, which builds with the shared config",
    (_name, page) => {
      const folder = path.join(FEATURE_SETS, page.frontend);

      // Each route on the way, for a page a route of another page loads (#12633).
      for (const route of [].concat(page.route || [])) {
        expect([route, fs.existsSync(path.join(folder, route))]).toEqual([
          route,
          true,
        ]);
      }
      expect(fs.existsSync(path.join(folder, "src", "Index.tsx"))).toBe(true);
      expect(
        fs.readFileSync(path.join(folder, "esbuild.config.js"), "utf8"),
      ).toMatch(/require\("Common\/UI\/esbuild-config"\)/);
      expect(Number.isInteger(page.ceiling) && page.ceiling > 0).toBe(true);
    },
  );
});

describe("compile.yml's compile-frontends job", () => {
  const job = yaml.load(fs.readFileSync(COMPILE_WORKFLOW, "utf8")).jobs[
    "compile-frontends"
  ];
  const steps = job.steps;
  const budget = steps.findIndex((step) => {
    return String(step.run || "").includes(SCRIPT);
  });

  test("runs the budget", () => {
    expect(budget).toBeGreaterThan(-1);
  });

  test("runs it once every frontend it builds is installed, Dashboard among them, whose sources Public Dashboard imports", () => {
    const installed = steps
      .slice(0, budget)
      .map((step) => {
        return (step.with || {})["working-directory"];
      })
      .filter(Boolean);

    expect(FRONTENDS).toContain("Dashboard");
    expect(installed).toEqual(
      expect.arrayContaining([
        "packages/Common",
        ...FRONTENDS.map((frontend) => {
          return `packages/App/FeatureSet/${frontend}`;
        }),
      ]),
    );
  });

  test("runs it unless the run was cancelled, under a limit of its own", () => {
    expect(steps[budget].if).toBe("${{ !cancelled() }}");
    expect(steps[budget]["timeout-minutes"]).toBeGreaterThan(0);
  });
});

/*
 * compile-frontends removes ee/, so it measures every page as the Community
 * Edition. The Enterprise image builds the Dashboard and the Admin
 * Dashboard with ee/'s UI, and compile-ee, which keeps ee/, holds their
 * pages to their Enterprise ceilings (#13475).
 */
describe("compile.yml's compile-ee job", () => {
  const job = yaml.load(fs.readFileSync(COMPILE_WORKFLOW, "utf8")).jobs[
    "compile-ee"
  ];
  const steps = job.steps;
  const budget = steps.findIndex((step) => {
    return String(step.run || "").includes(SCRIPT);
  });

  test("runs the budget, as the Enterprise Edition", () => {
    expect(budget).toBeGreaterThan(-1);
    expect((steps[budget].env || {}).ONEUPTIME_EDITION).toBe("enterprise");
    // ee/ is there: this job compiles it.
    expect(
      steps.some((step) => {
        return String(step.run || "").includes("rm -rf ee");
      }),
    ).toBe(false);
  });

  test("runs it once Common and every frontend with an Enterprise Edition are installed", () => {
    const installed = steps
      .slice(0, budget)
      .map((step) => {
        return (step.with || {})["working-directory"];
      })
      .filter(Boolean);

    expect(ENTERPRISE_FRONTENDS).toEqual(["Dashboard", "AdminDashboard"]);
    expect(installed).toEqual(
      expect.arrayContaining([
        "packages/Common",
        ...ENTERPRISE_FRONTENDS.map((frontend) => {
          return `packages/App/FeatureSet/${frontend}`;
        }),
      ]),
    );
  });

  test("runs it unless the run was cancelled, under a limit of its own", () => {
    expect(steps[budget].if).toBe("${{ !cancelled() }}");
    expect(steps[budget]["timeout-minutes"]).toBeGreaterThan(0);
  });
});
