import { afterAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";
import ts from "typescript";
import vm from "vm";
import zlib from "zlib";
import {
  describeLocaleAreaPlan,
  getDataSentences,
  getLocaleAreaPlan,
  getLocaleShardFiles,
  getSourceLiterals,
  getSpelledStrings,
  LocaleAreaMetafile,
  LocaleAreaPlanOptions,
  MAXIMUM_SHARED_COPIES,
  MINIMUM_SHARED_SHARD_BYTES,
  planLocaleAreas,
} from "../../UI/esbuild-locale-areas";
import {
  AREA_SHARDS_EXPORT,
  createRuntimeLocalesPlugin,
  getAreaLocaleModule,
  getLocaleAreasHandle,
  getLocaleModule,
  getLocaleSentences,
  getRuntimeLocale,
  getSentenceOfKey,
  LOCALE_SHARD_NAMESPACE,
  LocaleAreaPlan,
  LocaleAreasHandle,
  NO_BREAK_SPACES_SET_EXPORT,
  RuntimeLocalesPlugin,
  RuntimeLocaleTree,
  SAME_AS_ENGLISH_MARK,
  splitLocaleByPlan,
} from "../../UI/esbuild-locales";
import {
  NoBreakLocaleTree,
  withNoBreakSpacesInLocale,
} from "../../Types/NoBreakSpaces";
import { readDashboardSameAsEnglish } from "../Helpers/DashboardLocales";

/*
 * A production build of the Dashboard ships each language but English in
 * parts (#12408): a core, which loads before the first render, and shards,
 * each loaded with the areas of the Dashboard whose code spells its
 * sentences (Common/UI/esbuild-locale-areas.js plans them from a first
 * build of the bundle; esbuild-locales.js ships them).
 *
 * The plan, the split and the plugin's modules run here in-process. build()
 * runs in a node subprocess, the way the frontends' builds run it (esbuild
 * refuses to load under Common's jsdom jest environment; see
 * EsbuildConfig.test.ts), on a small frontend of its own; what it writes is
 * loaded as ES modules there, the way a browser loads it.
 */

const COMMON_DIR: string = path.resolve(__dirname, "..", "..");
const UI_DIR: string = path.join(COMMON_DIR, "UI");
const ESBUILD_CONFIG: string = path.join(UI_DIR, "esbuild-config.js");
const ESBUILD_LOCALES: string = path.join(UI_DIR, "esbuild-locales.js");
const DASHBOARD_LOCALES: string = path.resolve(
  COMMON_DIR,
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

// A build in a child process, and loading what it wrote, takes a while.
const BUILD_TIMEOUT_MS: number = 5 * 60 * 1000;

// A TypeScript source, by its name.
const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;
// What a production build names German's core, and each of its shards.
const GERMAN_CORE_FILE: RegExp = /^de-[A-Z0-9]{8}\.js$/;
const GERMAN_SHARD_FILE: RegExp = /^de\.[A-Za-z0-9-]+-[A-Z0-9]{8}\.js$/;
// And French's core, in a build that ships French too.
const FRENCH_CORE_FILE: RegExp = /^fr-[A-Z0-9]{8}\.js$/;

const temporaryRoots: Array<string> = [];

function makeTemporaryDirectory(): string {
  // realpath: a /tmp symlink must not make paths compare unequal.
  const directory: string = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-locale-areas-")),
  );
  temporaryRoots.push(directory);
  return directory;
}

afterAll(() => {
  while (temporaryRoots.length > 0) {
    fs.rmSync(temporaryRoots.pop() as string, {
      recursive: true,
      force: true,
    });
  }
});

function write(root: string, relativePath: string, contents: string): string {
  const filePath: string = path.join(root, relativePath);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, contents);
  return filePath;
}

function sorted(values: Iterable<string>): Array<string> {
  return Array.from(values).sort();
}

describe("getSpelledStrings: what a script the build wrote spells", () => {
  test("its strings, its templates' text and the names a minifier writes unquoted, not its comments or regular expressions", () => {
    const code: string = [
      '// "Commented out" is no word of the page',
      "const a = { Save: 1 };",
      'const b = "Cancel";',
      "const c = `Delete`;",
      "const d = /\"Quoted in a pattern'/g;",
      "const e = 'Close';",
      '/* "Block comment" */',
    ].join("\n");

    expect(
      sorted(
        getSpelledStrings(
          code,
          new Set([
            "Save",
            "Cancel",
            "Delete",
            "Close",
            "Commented out",
            "Block comment",
            "Quoted in a pattern",
            "Missing",
          ]),
        ),
      ),
    ).toEqual(["Cancel", "Close", "Delete", "Save"]);
  });

  test("a script it cannot parse fails the plan rather than misread it", () => {
    expect(() => {
      return getSpelledStrings('const a = "open', new Set(["open"]));
    }).toThrow();
  });
});

describe("getSourceLiterals: the strings a TypeScript source writes whole", () => {
  test("in quotes and backquotes, escapes read", () => {
    expect(
      getSourceLiterals(
        [
          'const a = "Save";',
          "const b = 'Can\\'t';",
          "const c = `Close`;",
          'const d = "\\u0041\\x42\\n\\u{1F600}";',
          'const e = "line \\',
          'continued";',
        ].join("\n"),
      ),
    ).toEqual(["Save", "Can't", "Close", "AB\n\u{1F600}", "line continued"]);
  });

  test("not a template with a substitution, but the strings in its substitutions, however deep", () => {
    expect(
      getSourceLiterals(
        [
          'const a = `Hello ${name}, ${"inner"}`;',
          'const b = `x ${ `y ${ "deeper" } z` } w`;',
          'const c = `${ { key: "in braces" }.key } done`;',
          'const d = "after";',
        ].join("\n"),
      ),
    ).toEqual(["inner", "deeper", "in braces", "after"]);
  });

  test("not in comments, nor in regular expressions, and a slash after an operand divides", () => {
    expect(
      getSourceLiterals(
        [
          '// "line comment"',
          '/* "block',
          ' comment" */',
          'const r = /"[a-z]\'/g; const s = "after a pattern";',
          'const t = /[/"]/; const u = "after a class";',
          'const v = a / b; const w = "x" / 2 / "y";',
        ].join("\n"),
      ),
    ).toEqual(["after a pattern", "after a class", "x", "y"]);
  });

  test("a quote that closes nothing on its line - an apostrophe in JSX text - costs that line alone", () => {
    expect(
      getSourceLiterals(
        ["const p = <p>Don't stop</p>;", 'const s = "kept";'].join("\n"),
      ),
    ).toEqual(["kept"]);
  });

  /*
   * What decides which sentences load first: a sentence the server spells
   * that this misses would reach a page as data, in English, when only an
   * area of it spells it too. Read file by file against TypeScript's own
   * parser, on server code the Dashboard's build reads (dataSources).
   */
  test.each([
    ["Common/Server/API", path.join(COMMON_DIR, "Server", "API")],
    ["Common/Models", path.join(COMMON_DIR, "Models")],
  ])(
    "reads every string TypeScript's parser reads in %s, and nothing else",
    (_name: string, directory: string) => {
      const files: Array<string> = [];
      const walk: (folder: string) => void = (folder: string): void => {
        for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
          const full: string = path.join(folder, entry.name);

          if (entry.isDirectory()) {
            walk(full);
          } else if (
            TYPESCRIPT_FILE.test(entry.name) &&
            !entry.name.endsWith(".d.ts")
          ) {
            files.push(full);
          }
        }
      };

      walk(directory);
      expect(files.length).toBeGreaterThan(100);

      const differing: Array<string> = [];

      for (const file of files) {
        const text: string = fs.readFileSync(file, "utf8");
        const parsed: Set<string> = new Set();
        const visit: (node: ts.Node) => void = (node: ts.Node): void => {
          if (
            ts.isStringLiteral(node) ||
            ts.isNoSubstitutionTemplateLiteral(node)
          ) {
            parsed.add(node.text);
          }

          ts.forEachChild(node, visit);
        };

        visit(
          ts.createSourceFile(
            file,
            text,
            ts.ScriptTarget.Latest,
            false,
            file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
          ),
        );

        const read: Set<string> = new Set(getSourceLiterals(text));

        if (
          read.size !== parsed.size ||
          Array.from(parsed).some((literal: string) => {
            return !read.has(literal);
          })
        ) {
          differing.push(path.relative(COMMON_DIR, file));
        }
      }

      // A file here: teach getSourceLiterals (esbuild-locale-areas.js) what it misreads in it.
      expect(differing).toEqual([]);
    },
  );
});

describe("getDataSentences: the sentences the server's code spells", () => {
  const SENTENCES: Set<string> = new Set([
    "Monitor is down",
    "From TSX",
    "Shared sentence",
    "From a declaration",
    "From a test",
    "From a spec",
    "From the tests folder",
    "From a dependency",
    "From a hidden folder",
    "From the locales",
    "From a build",
    "From the page",
    "From JavaScript",
    "Unused",
  ]);

  function sources(): { root: string; directories: Array<string> } {
    const root: string = makeTemporaryDirectory();

    write(
      root,
      "server/Api.ts",
      'export const m: string = "Monitor is down";\n',
    );
    write(root, "server/View.tsx", 'export const v = <p>{"From TSX"}</p>;\n');
    write(
      root,
      "server/Types.d.ts",
      'declare const t: "From a declaration";\n',
    );
    write(root, "server/Api.test.ts", 'it("From a test", () => {});\n');
    write(root, "server/Api.spec.tsx", 'it("From a spec", () => {});\n');
    write(
      root,
      "server/Tests/Helper.ts",
      'export const h = "From the tests folder";\n',
    );
    write(
      root,
      "server/node_modules/package/index.ts",
      'export const d = "From a dependency";\n',
    );
    write(
      root,
      "server/.cache/Hidden.ts",
      'export const c = "From a hidden folder";\n',
    );
    write(
      root,
      "server/Locales/Words.ts",
      'export const w = "From the locales";\n',
    );
    write(root, "server/build/Output.ts", 'export const o = "From a build";\n');
    write(root, "server/Page/Page.ts", 'export const p = "From the page";\n');
    write(root, "server/script.js", 'export const j = "From JavaScript";\n');
    write(root, "shared/Shared.ts", "export const s = 'Shared sentence';\n");

    return {
      root,
      directories: [path.join(root, "server"), path.join(root, "shared")],
    };
  }

  test("reads each TypeScript source of its folders, not tests, declarations, dependencies, outputs or the folders it is told to leave out", () => {
    const { root, directories } = sources();

    expect(
      sorted(
        getDataSentences(
          { directories, except: [path.join(root, "server", "Page")] },
          SENTENCES,
        ),
      ),
    ).toEqual(["From TSX", "Monitor is down", "Shared sentence"]);
  });

  test("a folder it is told to leave out is left out when listed too", () => {
    const { root, directories } = sources();

    expect(
      sorted(
        getDataSentences(
          { directories, except: [path.join(root, "shared")] },
          SENTENCES,
        ),
      ),
    ).toEqual(["From TSX", "From the page", "Monitor is down"]);
  });

  test("a folder that is not there fails the build, saying what to update", () => {
    const { root } = sources();

    expect(() => {
      return getDataSentences(
        { directories: [path.join(root, "moved")] },
        SENTENCES,
      );
    }).toThrow(/moved is not a directory\. Update the areas option/);
  });
});

/*
 * A bundle as esbuild's metafile and its written scripts describe it, the
 * Dashboard's shape: an entry whose chunk holds src/App.tsx, which loads
 * the routes lazily.
 */
interface FakeOutput {
  entryPoint?: string;
  inputs: Array<string>;
  imports?: Array<{ path: string; kind: string }>;
  code: string;
}

interface FakeImport {
  path: string;
  kind: string;
  original?: string;
}

interface FakeBundle {
  inputs: Record<string, Array<FakeImport>>;
  outputs: Record<string, FakeOutput>;
}

function statically(file: string): { path: string; kind: string } {
  return { path: file, kind: "import-statement" };
}

function lazily(file: string): { path: string; kind: string } {
  return { path: file, kind: "dynamic-import" };
}

function importOf(original: string, module: string): FakeImport {
  return { path: module, kind: "dynamic-import", original };
}

function metafileOf(bundle: FakeBundle): LocaleAreaMetafile {
  const metafile: LocaleAreaMetafile = { inputs: {}, outputs: {} };

  for (const [name, imports] of Object.entries(bundle.inputs)) {
    metafile.inputs[name] = { imports };
  }

  for (const [name, output] of Object.entries(bundle.outputs)) {
    const inputs: Record<string, unknown> = {};

    for (const input of output.inputs) {
      inputs[input] = { bytesInOutput: 1 };
    }

    metafile.outputs[name] = {
      ...(output.entryPoint ? { entryPoint: output.entryPoint } : {}),
      inputs,
      imports: output.imports || [],
    };
  }

  return metafile;
}

const ENGLISH: RuntimeLocaleTree = {
  Home: "Home",
  Save: "Save",
  "Logs page": "Logs page",
  "{{count}} log line": "{{count}} log line",
  "{{count}} log line_one": "{{count}} log line",
  "{{count}} log line_other": "{{count}} log lines",
  "Traces page": "Traces page",
  "From the server": "From the server",
  "Shared by logs and traces": "Shared by logs and traces",
  "Metrics page": "Metrics page",
  "Settings page": "Settings page",
  "Never spelled": "Never spelled",
  navbar: { title: "Title" },
};

function dashboardLike(): FakeBundle {
  return {
    inputs: {
      "src/Index.tsx": [statically("src/App.tsx")],
      "src/App.tsx": [
        importOf("./Routes/Logs", "src/Routes/Logs.tsx"),
        importOf("./Routes/Traces", "src/Routes/Traces.tsx"),
        importOf("./Routes/Metrics", "src/Routes/Metrics.tsx"),
        importOf("./Routes/Settings", "src/Routes/Settings.tsx"),
      ],
      "src/Routes/Logs.tsx": [],
      "src/Routes/Traces.tsx": [],
      "src/Routes/Metrics.tsx": [],
      "src/Routes/Settings.tsx": [],
    },
    outputs: {
      "dist/Index.js": {
        entryPoint: "src/Index.tsx",
        inputs: ["src/Index.tsx", "src/App.tsx"],
        imports: [
          statically("dist/chunk-core.js"),
          lazily("dist/Logs.js"),
          lazily("dist/Traces.js"),
          lazily("dist/Metrics.js"),
          lazily("dist/Settings.js"),
        ],
        code: [
          'import"./chunk-core.js";',
          't("Home");',
          'l("./Routes/Logs",()=>import("./Logs.js"));',
          'l("./Routes/Traces",()=>import("./Traces.js"));',
          'l("./Routes/Metrics",()=>import("./Metrics.js"));',
          'const s=()=>import("./Settings.js");',
        ].join(""),
      },
      "dist/chunk-core.js": {
        inputs: ["src/Components/Button.tsx"],
        code: "export const b={Save:1};",
      },
      "dist/Logs.js": {
        entryPoint: "src/Routes/Logs.tsx",
        inputs: ["src/Routes/Logs.tsx"],
        imports: [
          statically("dist/chunk-lt.js"),
          statically("dist/chunk-core.js"),
        ],
        code: 'import"./chunk-lt.js";export default["Logs page",`{{count}} log line`];',
      },
      "dist/Traces.js": {
        entryPoint: "src/Routes/Traces.tsx",
        inputs: ["src/Routes/Traces.tsx"],
        imports: [statically("dist/chunk-lt.js")],
        code: 'import"./chunk-lt.js";export default["Traces page","From the server"];',
      },
      "dist/chunk-lt.js": {
        inputs: ["src/Components/LogTable.tsx"],
        code: 'export const s="Shared by logs and traces";',
      },
      "dist/Metrics.js": {
        entryPoint: "src/Routes/Metrics.tsx",
        inputs: ["src/Routes/Metrics.tsx"],
        code: 'export default["Metrics page","Save"];',
      },
      "dist/Settings.js": {
        entryPoint: "src/Routes/Settings.tsx",
        inputs: ["src/Routes/Settings.tsx"],
        code: 'export default["Settings page"];',
      },
    },
  };
}

function planOf(
  bundle: FakeBundle,
  options: Partial<LocaleAreaPlanOptions> = {},
): LocaleAreaPlan {
  return getLocaleAreaPlan({
    metafile: metafileOf(bundle),
    readOutput: (name: string): string | undefined => {
      return bundle.outputs[name]?.code;
    },
    entryPoint: "src/Index.tsx",
    importer: "src/App.tsx",
    fallback: ENGLISH,
    dataSentences: new Set(["From the server"]),
    ...options,
  });
}

// Each shard as its name, its areas and its sentences.
function shardsOf(
  plan: LocaleAreaPlan,
): Array<{ name: string; areas: Array<string>; sentences: Array<string> }> {
  return plan.shards.map(
    (shard: {
      name: string;
      areas: Array<string>;
      sentences: Array<string>;
    }) => {
      return {
        name: shard.name,
        areas: shard.areas,
        sentences: shard.sentences,
      };
    },
  );
}

const SETTINGS_SKIPPED: { area: string; reason: string } = {
  area: "./Routes/Settings",
  reason: "src/App.tsx does not load it with its words (withLocaleArea)",
};

describe("getLocaleAreaPlan: which sentences load first, and which with each area", () => {
  test("an area is an import src/App.tsx makes lazily and names: its sentences go with it, a sentence two areas spell with both", () => {
    const plan: LocaleAreaPlan = planOf(dashboardLike());

    expect(plan.areas).toEqual([
      "./Routes/Logs",
      "./Routes/Traces",
      "./Routes/Metrics",
    ]);
    expect(shardsOf(plan)).toEqual([
      {
        name: "Logs",
        areas: ["./Routes/Logs"],
        // A plural's sentence, which its forms follow.
        sentences: [
          "Logs page",
          "Shared by logs and traces",
          "{{count}} log line",
        ],
      },
      {
        name: "Traces",
        areas: ["./Routes/Traces"],
        sentences: ["Shared by logs and traces", "Traces page"],
      },
      {
        name: "Metrics",
        areas: ["./Routes/Metrics"],
        sentences: ["Metrics page"],
      },
    ]);
    expect(plan.shardsOfArea).toEqual(
      new Map([
        ["./Routes/Logs", [0]],
        ["./Routes/Traces", [1]],
        ["./Routes/Metrics", [2]],
      ]),
    );
    expect(plan.shardsOfSentence.get("Shared by logs and traces")).toEqual([
      0, 1,
    ]);
  });

  test("the core is what the first load spells, what the server can send, what no code spells, and the words of an import that is not an area", () => {
    const plan: LocaleAreaPlan = planOf(dashboardLike());
    const inShards: Set<string> = new Set(plan.shardsOfSentence.keys());

    expect(
      sorted(
        Array.from(plan.sentences).filter((sentence: string) => {
          return !inShards.has(sentence);
        }),
      ),
    ).toEqual([
      // Spelled by the traces' area too, but the server can send it.
      "From the server",
      // The entry's, and an area's too.
      "Home",
      "Never spelled",
      "Save",
      // src/App.tsx imports the settings without naming them.
      "Settings page",
    ]);
    expect([plan.coreSentences, plan.dataSentences]).toEqual([5, 1]);
    expect(plan.skipped).toEqual([SETTINGS_SKIPPED]);
    // A nested key is no sentence: the code names a path into it.
    expect(plan.sentences.has("navbar")).toBe(false);
    expect(plan.sentences.size).toBe(10);
  });

  test("a group of sentences several areas spell is a shard of its own from minimumSharedBytes of English, keys and values as JSON", () => {
    // "Shared by logs and traces": its key and value, quoted, and a colon and comma.
    const groupBytes: number =
      2 * JSON.stringify("Shared by logs and traces").length + 2;

    expect(MINIMUM_SHARED_SHARD_BYTES).toBe(4096);

    const own: LocaleAreaPlan = planOf(dashboardLike(), {
      minimumSharedBytes: groupBytes + 1,
    });
    const shared: LocaleAreaPlan = planOf(dashboardLike(), {
      minimumSharedBytes: groupBytes,
    });

    expect(shardsOf(own)).toEqual(shardsOf(planOf(dashboardLike())));
    expect(shardsOf(shared)).toEqual([
      {
        name: "Logs",
        areas: ["./Routes/Logs"],
        sentences: ["Logs page", "{{count}} log line"],
      },
      {
        name: "Traces",
        areas: ["./Routes/Traces"],
        sentences: ["Traces page"],
      },
      {
        name: "Metrics",
        areas: ["./Routes/Metrics"],
        sentences: ["Metrics page"],
      },
      {
        name: "shared-1",
        areas: ["./Routes/Logs", "./Routes/Traces"],
        sentences: ["Shared by logs and traces"],
      },
    ]);
    expect(shared.shardsOfArea.get("./Routes/Logs")).toEqual([0, 3]);
    expect(shared.shardsOfArea.get("./Routes/Traces")).toEqual([1, 3]);
    expect(shared.digest).not.toBe(own.digest);
  });

  /*
   * #12563: copied into every area that spells it, a small group took the
   * Dashboard's shards to 140.9 MB, 35.1 MB as brotli. One shard of the
   * small groups more than maximumCopies areas spell holds each of their
   * words once: 99.1 MB, 24.9 MB as brotli.
   */
  test("a group under minimumSharedBytes that more than maximumCopies areas spell joins one shard of every such group, which each of their areas loads", () => {
    expect(MAXIMUM_SHARED_COPIES).toBe(8);

    // A second small group: the traces' and the metrics' areas spell it.
    const bundle: FakeBundle = dashboardLike();

    bundle.outputs["dist/Traces.js"]!.code =
      'import"./chunk-lt.js";export default["Traces page","From the server","Shared by traces and metrics"];';
    bundle.outputs["dist/Metrics.js"]!.code =
      'export default["Metrics page","Save","Shared by traces and metrics"];';

    const fallback: RuntimeLocaleTree = {
      ...ENGLISH,
      "Shared by traces and metrics": "Shared by traces and metrics",
    };

    // Two areas spell each group: copied into both while two may be.
    const copied: LocaleAreaPlan = planOf(bundle, {
      fallback: fallback,
      maximumCopies: 2,
    });

    expect(shardsOf(copied)).toEqual([
      {
        name: "Logs",
        areas: ["./Routes/Logs"],
        sentences: [
          "Logs page",
          "Shared by logs and traces",
          "{{count}} log line",
        ],
      },
      {
        name: "Traces",
        areas: ["./Routes/Traces"],
        sentences: [
          "Shared by logs and traces",
          "Shared by traces and metrics",
          "Traces page",
        ],
      },
      {
        name: "Metrics",
        areas: ["./Routes/Metrics"],
        sentences: ["Metrics page", "Shared by traces and metrics"],
      },
    ]);
    expect(shardsOf(planOf(bundle, { fallback: fallback }))).toEqual(
      shardsOf(copied),
    );

    // Past one copy, both groups are one shard, which each of their areas loads.
    const widely: LocaleAreaPlan = planOf(bundle, {
      fallback: fallback,
      maximumCopies: 1,
    });

    expect(shardsOf(widely)).toEqual([
      {
        name: "Logs",
        areas: ["./Routes/Logs"],
        sentences: ["Logs page", "{{count}} log line"],
      },
      {
        name: "Traces",
        areas: ["./Routes/Traces"],
        sentences: ["Traces page"],
      },
      {
        name: "Metrics",
        areas: ["./Routes/Metrics"],
        sentences: ["Metrics page"],
      },
      {
        name: "shared-widely",
        areas: ["./Routes/Logs", "./Routes/Traces", "./Routes/Metrics"],
        sentences: [
          "Shared by logs and traces",
          "Shared by traces and metrics",
        ],
      },
    ]);
    expect(widely.shardsOfArea).toEqual(
      new Map([
        ["./Routes/Logs", [0, 3]],
        ["./Routes/Traces", [1, 3]],
        ["./Routes/Metrics", [2, 3]],
      ]),
    );
    expect(widely.shardsOfSentence.get("Shared by traces and metrics")).toEqual(
      [3],
    );
    expect(widely.digest).not.toBe(copied.digest);

    // A group of minimumSharedBytes or more is a shard of its own, however many areas spell it.
    const large: LocaleAreaPlan = planOf(bundle, {
      fallback: fallback,
      maximumCopies: 1,
      minimumSharedBytes: 1,
    });

    expect(
      shardsOf(large).map((shard: { name: string; areas: Array<string> }) => {
        return [shard.name, shard.areas];
      }),
    ).toEqual([
      ["Logs", ["./Routes/Logs"]],
      ["Traces", ["./Routes/Traces"]],
      ["Metrics", ["./Routes/Metrics"]],
      ["shared-1", ["./Routes/Logs", "./Routes/Traces"]],
      ["shared-2", ["./Routes/Traces", "./Routes/Metrics"]],
    ]);
  });

  test("an area another module of src/App.tsx's chunk imports too loads its words with the core", () => {
    const bundle: FakeBundle = dashboardLike();

    bundle.inputs["src/Components/Nav.tsx"] = [
      { path: "src/Routes/Metrics.tsx", kind: "dynamic-import" },
    ];
    bundle.outputs["dist/Index.js"]!.inputs.push("src/Components/Nav.tsx");

    const plan: LocaleAreaPlan = planOf(bundle);

    expect(plan.areas).toEqual(["./Routes/Logs", "./Routes/Traces"]);
    expect(plan.skipped).toEqual([
      {
        area: "./Routes/Metrics",
        reason:
          "another module of src/App.tsx's chunk imports src/Routes/Metrics.tsx too",
      },
      SETTINGS_SKIPPED,
    ]);
    expect(plan.shardsOfSentence.has("Metrics page")).toBe(false);
    expect(plan.coreSentences).toBe(6);
  });

  test("a module src/App.tsx also imports without naming it loads its words with the core, however else it is imported", () => {
    const bundle: FakeBundle = dashboardLike();

    bundle.inputs["src/App.tsx"]!.push(
      importOf("./Routes/Settings.tsx", "src/Routes/Settings.tsx"),
    );
    bundle.outputs["dist/Index.js"]!.code +=
      'l("./Routes/Settings.tsx",()=>import("./Settings.js"));';

    expect(planOf(bundle).skipped).toEqual([
      SETTINGS_SKIPPED,
      {
        area: "./Routes/Settings.tsx",
        reason:
          "src/App.tsx also loads src/Routes/Settings.tsx without its words",
      },
    ]);
  });

  test("an area that loads another area's code itself loads that area's words with its own", () => {
    const bundle: FakeBundle = dashboardLike();

    bundle.outputs["dist/Logs.js"]!.imports!.push(lazily("dist/Traces.js"));

    const plan: LocaleAreaPlan = planOf(bundle);

    expect(shardsOf(plan)[0]).toEqual({
      name: "Logs",
      areas: ["./Routes/Logs"],
      sentences: [
        "Logs page",
        "Shared by logs and traces",
        "Traces page",
        "{{count}} log line",
      ],
    });
    expect(plan.shardsOfSentence.get("Traces page")).toEqual([0, 1]);
  });

  test("is the same plan whatever order the metafile lists the outputs in, and a stylesheet of the entry does not stand in for its script", () => {
    const bundle: FakeBundle = dashboardLike();
    const reversed: FakeBundle = {
      inputs: bundle.inputs,
      outputs: Object.fromEntries(Object.entries(bundle.outputs).reverse()),
    };
    const withStylesheet: FakeBundle = {
      inputs: bundle.inputs,
      outputs: {
        ...bundle.outputs,
        "dist/Index.css": {
          entryPoint: "src/Index.tsx",
          inputs: ["src/Index.css"],
          code: "",
        },
      },
    };
    const plan: LocaleAreaPlan = planOf(bundle);

    for (const other of [planOf(reversed), planOf(withStylesheet)]) {
      expect(shardsOf(other)).toEqual(shardsOf(plan));
      expect(other.digest).toBe(plan.digest);
      expect(other.coreSentences).toBe(plan.coreSentences);
    }
  });

  test("gives two areas whose imports end alike shards of different names", () => {
    const bundle: FakeBundle = dashboardLike();

    bundle.inputs["src/App.tsx"]!.push(
      importOf("./Pages/Logs", "src/Pages/Logs.tsx"),
    );
    bundle.inputs["src/Pages/Logs.tsx"] = [];
    bundle.outputs["dist/Index.js"]!.imports!.push(lazily("dist/PagesLogs.js"));
    bundle.outputs["dist/Index.js"]!.code +=
      'l("./Pages/Logs",()=>import("./PagesLogs.js"));';
    bundle.outputs["dist/PagesLogs.js"] = {
      entryPoint: "src/Pages/Logs.tsx",
      inputs: ["src/Pages/Logs.tsx"],
      code: 'export default["Never spelled"];',
    };

    const plan: LocaleAreaPlan = planOf(bundle, {
      dataSentences: new Set(),
    });

    expect(
      plan.shards.map((shard: { name: string }) => {
        return shard.name;
      }),
    ).toEqual(["Logs", "Traces", "Metrics", "Logs-2"]);
  });

  test("fails, naming what to update, where the entry or src/App.tsx is not in the build, or a script it lists was not written", () => {
    expect(() => {
      return planOf(dashboardLike(), { entryPoint: "src/Missing.tsx" });
    }).toThrow("getLocaleAreaPlan: no output was built from src/Missing.tsx.");
    expect(() => {
      return planOf(dashboardLike(), { importer: "src/Moved.tsx" });
    }).toThrow(
      "getLocaleAreaPlan: src/Moved.tsx is not in the build. Has it moved? Update the areas option of createRuntimeLocalesPlugin.",
    );

    const bundle: FakeBundle = dashboardLike();

    expect(() => {
      return getLocaleAreaPlan({
        metafile: metafileOf(bundle),
        readOutput: (name: string): string | undefined => {
          return name === "dist/Traces.js"
            ? undefined
            : bundle.outputs[name]?.code;
        },
        entryPoint: "src/Index.tsx",
        importer: "src/App.tsx",
        fallback: ENGLISH,
      });
    }).toThrow("getLocaleAreaPlan: the build wrote no dist/Traces.js.");
  });

  test("says what loads first, how many shards, and each import whose words load first, and why", () => {
    expect(describeLocaleAreaPlan(planOf(dashboardLike()))).toBe(
      "5 of 10 sentences load first (1 as data the server can send), the rest in 3 shards for 3 areas; ./Routes/Settings loads its words with them: src/App.tsx does not load it with its words (withLocaleArea)",
    );
  });
});

describe("getLocaleShardFiles: the files a build wrote the shards to", () => {
  test("are the outputs of the shards' modules, by absolute path, and not the languages' cores", () => {
    const metafile: LocaleAreaMetafile = {
      inputs: {},
      outputs: {
        "public/dist/de-AAAAAAAA.js": {
          entryPoint: "src/Locales/de.json",
          inputs: {},
        },
        "public/dist/de.Logs-BBBBBBBB.js": {
          entryPoint: `${LOCALE_SHARD_NAMESPACE}:de.Logs.json`,
          inputs: {},
        },
        "public/dist/Index.js": { entryPoint: "src/Index.tsx", inputs: {} },
        "public/dist/chunk-CCCCCCCC.js": { inputs: {} },
        "public/dist/ja.shared-1-DDDDDDDD.js": {
          entryPoint: `${LOCALE_SHARD_NAMESPACE}:ja.shared-1.json`,
          inputs: {},
        },
      },
    };

    expect(getLocaleShardFiles(metafile, "/frontend")).toEqual([
      path.resolve("/frontend", "public/dist/de.Logs-BBBBBBBB.js"),
      path.resolve("/frontend", "public/dist/ja.shared-1-DDDDDDDD.js"),
    ]);
  });
});

// A plan of the fallback's sentences, by shard: what splitLocaleByPlan reads.
function planPlacing(
  fallback: RuntimeLocaleTree,
  placed: Record<string, Array<number>>,
  shardCount: number,
): LocaleAreaPlan {
  const shards: Array<{
    name: string;
    areas: Array<string>;
    sentences: Array<string>;
  }> = Array.from({ length: shardCount }, (_: unknown, index: number) => {
    return { name: `shard-${index}`, areas: [], sentences: [] };
  });

  for (const [sentence, indices] of Object.entries(placed)) {
    for (const index of indices) {
      shards[index]!.sentences.push(sentence);
    }
  }

  return {
    areas: [],
    skipped: [],
    shards,
    sentences: getLocaleSentences(fallback),
    shardsOfSentence: new Map(Object.entries(placed)),
    shardsOfArea: new Map(),
    coreSentences: 0,
    dataSentences: 0,
    digest: "test",
  };
}

describe("splitLocaleByPlan: a language in the parts a plan names", () => {
  test("a key goes where its sentence goes, a plural's forms and their marks with it; a nested key, and a key no sentence of the plan's, stay in the core", () => {
    const german: RuntimeLocaleTree = {
      Home: "Startseite",
      "Logs page": "Protokollseite",
      "{{count}} log line_one": "{{count}} Protokollzeile",
      [`{{count}} log line_one${SAME_AS_ENGLISH_MARK}`]: "{{count}} log line",
      "{{count}} log line_other": "{{count}} Protokollzeilen",
      "Shared by logs and traces": "Von beiden geteilt",
      "Only German": "Nur Deutsch",
      navbar: { title: "Titel" },
    };
    const plan: LocaleAreaPlan = planPlacing(
      ENGLISH,
      {
        "Logs page": [0],
        "{{count}} log line": [0],
        "Shared by logs and traces": [0, 1],
      },
      2,
    );

    expect(getSentenceOfKey("{{count}} log line_other", plan.sentences)).toBe(
      "{{count}} log line",
    );
    expect(
      getSentenceOfKey(
        `{{count}} log line_one${SAME_AS_ENGLISH_MARK}`,
        plan.sentences,
      ),
    ).toBe("{{count}} log line");
    // A suffix of a key that is no plural's form is the key's own.
    expect(getSentenceOfKey("Only_one", plan.sentences)).toBe("Only_one");

    expect(splitLocaleByPlan(german, plan)).toEqual({
      core: {
        Home: "Startseite",
        "Only German": "Nur Deutsch",
        navbar: { title: "Titel" },
      },
      shards: [
        {
          "Logs page": "Protokollseite",
          "{{count}} log line_one": "{{count}} Protokollzeile",
          [`{{count}} log line_one${SAME_AS_ENGLISH_MARK}`]:
            "{{count}} log line",
          "{{count}} log line_other": "{{count}} Protokollzeilen",
          "Shared by logs and traces": "Von beiden geteilt",
        },
        { "Shared by logs and traces": "Von beiden geteilt" },
      ],
    });
  });

  /*
   * The Dashboard's own languages, as they ship, spread over shards by each
   * sentence's digest: the core and the shards together are the language,
   * each entry where the plan puts its sentence and nowhere else.
   */
  test.each(["de", "fr", "ru"])(
    "the Dashboard's %s: its core and its shards together are the language as it ships",
    (language: string) => {
      const english: RuntimeLocaleTree = JSON.parse(
        fs.readFileSync(path.join(DASHBOARD_LOCALES, "en.json"), "utf8"),
      ) as RuntimeLocaleTree;
      const shipped: RuntimeLocaleTree = getRuntimeLocale({
        language,
        fallbackLanguage: "en",
        locale: JSON.parse(
          fs.readFileSync(
            path.join(DASHBOARD_LOCALES, `${language}.json`),
            "utf8",
          ),
        ) as RuntimeLocaleTree,
        fallback: english,
        sameAsEnglish: readDashboardSameAsEnglish(language),
      });
      const placed: Record<string, Array<number>> = {};

      for (const sentence of getLocaleSentences(english)) {
        const bucket: number =
          crypto.createHash("sha1").update(sentence).digest().readUInt8(0) % 10;

        if (bucket >= 4 && bucket <= 7) {
          placed[sentence] = [bucket - 4];
        } else if (bucket === 8) {
          placed[sentence] = [0, 1];
        } else if (bucket === 9) {
          placed[sentence] = [1, 2, 3];
        }
      }

      const plan: LocaleAreaPlan = planPlacing(english, placed, 4);
      const { core, shards } = splitLocaleByPlan(shipped, plan);
      const misplaced: Array<string> = [];

      for (const key of Object.keys(shipped)) {
        const indices: Array<number> | undefined =
          typeof shipped[key] === "string"
            ? placed[getSentenceOfKey(key, plan.sentences)]
            : undefined;
        const holders: Array<number> = shards
          .map((shard: RuntimeLocaleTree, index: number) => {
            return Object.prototype.hasOwnProperty.call(shard, key)
              ? index
              : -1;
          })
          .filter((index: number) => {
            return index >= 0;
          });

        if (
          JSON.stringify(holders) !== JSON.stringify(indices || []) ||
          Object.prototype.hasOwnProperty.call(core, key) === Boolean(indices)
        ) {
          misplaced.push(key);
        }
      }

      expect(misplaced).toEqual([]);
      expect(Object.assign({}, core, ...shards)).toEqual(shipped);
      // Each part holds a good share, so the test splits something.
      for (const part of [core, ...shards]) {
        expect(Object.keys(part).length).toBeGreaterThan(1000);
      }
    },
  );
});

/*
 * A language's module run as a browser would, its imports stubbed: its
 * default export, and each area's shards as the specifiers they import.
 */
function evaluateLocaleModule(source: string): {
  core: RuntimeLocaleTree;
  areaShards: Record<string, Array<string>> | undefined;
  // True when the module says the build set its words (#12409).
  noBreakSpacesSet?: unknown;
} {
  const context: Record<string, unknown> = {
    load: (specifier: string): string => {
      return specifier;
    },
  };

  vm.runInNewContext(
    source
      .replace("export default ", "core = ")
      .replace(`export const ${AREA_SHARDS_EXPORT} = `, "areaShards = ")
      .replace(
        `export const ${NO_BREAK_SPACES_SET_EXPORT} = `,
        "noBreakSpacesSet = ",
      )
      .replace(/\bimport\(/g, "load("),
    context,
  );

  const table: Record<string, Array<() => string>> | undefined = context[
    "areaShards"
  ] as Record<string, Array<() => string>> | undefined;

  return {
    core: JSON.parse(JSON.stringify(context["core"])) as RuntimeLocaleTree,
    noBreakSpacesSet: context["noBreakSpacesSet"],
    areaShards: table
      ? Object.fromEntries(
          Object.entries(table).map(
            ([area, loaders]: [string, Array<() => string>]) => {
              return [
                area,
                loaders.map((load: () => string) => {
                  return load();
                }),
              ];
            },
          ),
        )
      : undefined,
  };
}

describe("getAreaLocaleModule: a language's module when it ships in parts", () => {
  test("its core is its default export, and each area gets the loaders of the shards it needs that hold anything", () => {
    const plan: LocaleAreaPlan = planPlacing(ENGLISH, {}, 3);

    plan.areas = ["./Routes/Logs", "./Routes/Traces", "./Routes/Metrics"];
    plan.shardsOfArea = new Map([
      ["./Routes/Logs", [0, 1]],
      ["./Routes/Traces", [1]],
      ["./Routes/Metrics", [2, 0]],
    ]);

    const source: string = getAreaLocaleModule({
      core: { Home: "Startseite" },
      shards: [
        { "Logs page": "Protokollseite" },
        {},
        { "Metrics page": "Metrikseite" },
      ],
      plan,
      specifierOf: (index: number): string => {
        return `${LOCALE_SHARD_NAMESPACE}:de/${index}`;
      },
    });

    expect(source.startsWith(getLocaleModule({ Home: "Startseite" }))).toBe(
      true,
    );
    expect(evaluateLocaleModule(source)).toEqual({
      core: { Home: "Startseite" },
      areaShards: {
        // The traces need only a shard German has nothing in.
        "./Routes/Logs": [`${LOCALE_SHARD_NAMESPACE}:de/0`],
        "./Routes/Metrics": [
          `${LOCALE_SHARD_NAMESPACE}:de/2`,
          `${LOCALE_SHARD_NAMESPACE}:de/0`,
        ],
      },
    });
    expect(source).not.toContain(NO_BREAK_SPACES_SET_EXPORT);
  });

  /*
   * A language whose words the build set says so beside its core (#12409):
   * its shards are cut from the same set words, and the page reads the
   * language's module, not a shard's, to know (Dashboard/src/Utils/
   * I18nLocaleLoader.ts).
   */
  test("says the build set its words, the shards' too, when it did", () => {
    const plan: LocaleAreaPlan = planPlacing(ENGLISH, {}, 1);

    plan.areas = ["./Routes/Logs"];
    plan.shardsOfArea = new Map([["./Routes/Logs", [0]]]);

    const options: Parameters<typeof getAreaLocaleModule>[0] = {
      core: { Home: "Startseite" },
      shards: [{ "Logs page": "Protokollseite" }],
      plan,
      specifierOf: (index: number): string => {
        return `${LOCALE_SHARD_NAMESPACE}:de/${index}`;
      },
    };
    const marked: string = getAreaLocaleModule({
      ...options,
      noBreakSpacesSet: true,
    });

    expect(
      marked.startsWith(
        getLocaleModule({ Home: "Startseite" }, { noBreakSpacesSet: true }),
      ),
    ).toBe(true);
    expect(evaluateLocaleModule(marked)).toEqual({
      ...evaluateLocaleModule(getAreaLocaleModule(options)),
      noBreakSpacesSet: true,
    });
  });
});

/*
 * The plugin's hooks, called as esbuild calls them: a locale file's module,
 * a shard's specifier resolved, and a shard's module.
 */
interface LoadResult {
  contents?: string;
  errors?: Array<{ text: string }>;
}

interface ResolveResult {
  path?: string;
  namespace?: string;
  pluginData?: unknown;
  errors?: Array<{ text: string }>;
}

interface PluginHooks {
  load: (filePath: string) => LoadResult | undefined;
  resolve: (specifier: string) => ResolveResult | undefined;
  loadShard: (resolved: ResolveResult) => LoadResult | undefined;
  resolvers: number;
}

function hooksOf(plugin: RuntimeLocalesPlugin): PluginHooks {
  const loads: Array<{
    namespace: string;
    callback: (args: {
      path: string;
      pluginData?: unknown;
    }) => LoadResult | undefined;
  }> = [];
  const resolves: Array<(args: { path: string }) => ResolveResult | undefined> =
    [];

  plugin.setup({
    initialOptions: {},
    onLoad: (
      options: { filter: RegExp; namespace?: string },
      callback: (args: {
        path: string;
        pluginData?: unknown;
      }) => LoadResult | undefined,
    ): void => {
      loads.push({ namespace: options.namespace || "file", callback });
    },
    onResolve: (
      _options: { filter: RegExp },
      callback: (args: { path: string }) => ResolveResult | undefined,
    ): void => {
      resolves.push(callback);
    },
  });

  type Loader = (args: {
    path: string;
    pluginData?: unknown;
  }) => LoadResult | undefined;

  const loaderIn: (namespace: string) => Loader = (
    namespace: string,
  ): Loader => {
    return loads.find((entry: { namespace: string }) => {
      return entry.namespace === namespace;
    })!.callback;
  };

  return {
    load: (filePath: string): LoadResult | undefined => {
      return loaderIn("file")({ path: filePath });
    },
    resolve: (specifier: string): ResolveResult | undefined => {
      return resolves[0]!({ path: specifier });
    },
    loadShard: (resolved: ResolveResult): LoadResult | undefined => {
      return loaderIn(LOCALE_SHARD_NAMESPACE)({
        path: resolved.path as string,
        pluginData: resolved.pluginData,
      });
    },
    resolvers: resolves.length,
  };
}

const PLUGIN_ENGLISH: RuntimeLocaleTree = {
  Home: "Home",
  "Only A": "Only A",
  "Only B": "Only B",
  Shared: "Shared",
  "{{count}} file": "{{count}} file",
  "{{count}} file_one": "{{count}} file",
  "{{count}} file_other": "{{count}} files",
  nav: { title: "Title" },
};

const PLUGIN_GERMAN: RuntimeLocaleTree = {
  Home: "Startseite",
  "Only A": "Nur A",
  "Only B": "Nur B",
  Shared: "Geteilt",
  "{{count}} file_one": "{{count}} Datei",
  "{{count}} file_other": "{{count}} Dateien",
  nav: { title: "Titel" },
};

interface PluginFixture {
  root: string;
  locales: string;
  importer: string;
  plugin: RuntimeLocalesPlugin;
  handle: LocaleAreasHandle;
  hooks: PluginHooks;
  shipped: RuntimeLocaleTree;
  plan: LocaleAreaPlan;
}

function pluginFixture(): PluginFixture {
  const root: string = makeTemporaryDirectory();
  const locales: string = path.join(root, "src", "Locales");

  write(locales, "en.json", JSON.stringify(PLUGIN_ENGLISH));
  write(locales, "de.json", JSON.stringify(PLUGIN_GERMAN));
  write(locales, "fr.json", JSON.stringify({ Home: "Accueil" }));
  write(root, "server/Api.ts", 'export const s: string = "Home";\n');

  const importer: string = path.join(root, "src", "App.ts");
  const plugin: RuntimeLocalesPlugin = createRuntimeLocalesPlugin({
    localesDirectory: locales,
    fallbackLanguage: "en",
    areas: {
      importer,
      dataSources: { directories: [path.join(root, "server")] },
    },
  });
  const plan: LocaleAreaPlan = planPlacing(
    PLUGIN_ENGLISH,
    { "Only A": [0], Shared: [0, 1], "{{count}} file": [0], "Only B": [1] },
    2,
  );

  plan.areas = ["./Areas/A", "./Areas/B"];
  plan.shards[0]!.name = "A";
  plan.shards[1]!.name = "B";
  plan.shardsOfArea = new Map([
    ["./Areas/A", [0]],
    ["./Areas/B", [1]],
  ]);
  plan.digest = "first";

  return {
    root,
    locales,
    importer,
    plugin,
    handle: getLocaleAreasHandle(plugin) as LocaleAreasHandle,
    hooks: hooksOf(plugin),
    shipped: getRuntimeLocale({
      language: "de",
      fallbackLanguage: "en",
      locale: PLUGIN_GERMAN,
      fallback: PLUGIN_ENGLISH,
    }),
    plan,
  };
}

describe("the locales plugin made with areas", () => {
  test("ships each language whole until a plan comes, empty while the build reads the code, then in parts - English whole all along", () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");
    const english: string = path.join(fixture.locales, "en.json");
    const whole: string = getLocaleModule(fixture.shipped);

    expect(fixture.hooks.load(german)!.contents).toBe(whole);

    fixture.handle.analyze();
    expect(fixture.hooks.load(german)!.contents).toBe("export default {};\n");
    expect(fixture.hooks.load(english)!.contents).toBe("export default {};\n");

    fixture.handle.split(fixture.plan);
    expect(
      evaluateLocaleModule(fixture.hooks.load(german)!.contents as string),
    ).toEqual({
      core: { Home: "Startseite", nav: { title: "Titel" } },
      areaShards: {
        "./Areas/A": [`${LOCALE_SHARD_NAMESPACE}:de/0`],
        "./Areas/B": [`${LOCALE_SHARD_NAMESPACE}:de/1`],
      },
    });
    expect(fixture.hooks.load(english)!.contents).toBe(
      getLocaleModule(
        getRuntimeLocale({
          language: "en",
          fallbackLanguage: "en",
          locale: PLUGIN_ENGLISH,
        }),
      ),
    );

    fixture.handle.whole();
    expect(fixture.hooks.load(german)!.contents).toBe(whole);
  });

  test("a shard is a module named for its language and itself, holding its entries of the language", () => {
    const fixture: PluginFixture = pluginFixture();

    fixture.handle.split(fixture.plan);
    fixture.hooks.load(path.join(fixture.locales, "de.json"));

    const resolved: ResolveResult = fixture.hooks.resolve(
      `${LOCALE_SHARD_NAMESPACE}:de/0`,
    ) as ResolveResult;

    expect(resolved).toEqual({
      path: "de.A.json",
      namespace: LOCALE_SHARD_NAMESPACE,
      pluginData: { language: "de", index: 0 },
    });
    expect(fixture.hooks.loadShard(resolved)!.contents).toBe(
      getLocaleModule({
        "Only A": "Nur A",
        Shared: "Geteilt",
        "{{count}} file_one": "{{count}} Datei",
        "{{count}} file_other": "{{count}} Dateien",
      }),
    );
    expect(
      fixture.hooks.loadShard(
        fixture.hooks.resolve(
          `${LOCALE_SHARD_NAMESPACE}:de/1`,
        ) as ResolveResult,
      )!.contents,
    ).toBe(getLocaleModule({ "Only B": "Nur B", Shared: "Geteilt" }));
  });

  test("a shard the plan has not, or one of a language not split first, fails the build", () => {
    const fixture: PluginFixture = pluginFixture();

    fixture.handle.split(fixture.plan);

    expect(fixture.hooks.resolve(`${LOCALE_SHARD_NAMESPACE}:de/7`)).toEqual({
      errors: [
        {
          text: `${LOCALE_SHARD_NAMESPACE}:de/7: the plan the build split with has no such shard.`,
        },
      ],
    });
    expect(
      fixture.hooks.loadShard(
        fixture.hooks.resolve(
          `${LOCALE_SHARD_NAMESPACE}:fr/0`,
        ) as ResolveResult,
      ),
    ).toEqual({
      errors: [{ text: "fr.A.json: its language was not split before it." }],
    });
  });

  test("keeps a language's parts while the plan is the same, and makes them again for another", () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");

    fixture.handle.split(fixture.plan);

    const first: LoadResult | undefined = fixture.hooks.load(german);

    fixture.handle.split(fixture.plan);
    expect(fixture.hooks.load(german)).toBe(first);

    const other: LocaleAreaPlan = {
      ...fixture.plan,
      shards: [fixture.plan.shards[1]!, fixture.plan.shards[0]!],
      shardsOfSentence: new Map([
        ["Only A", [1]],
        ["Shared", [0, 1]],
        ["{{count}} file", [1]],
        ["Only B", [0]],
      ]),
      shardsOfArea: new Map([
        ["./Areas/A", [1]],
        ["./Areas/B", [0]],
      ]),
      digest: "second",
    };

    fixture.handle.split(other);
    expect(fixture.hooks.load(german)).not.toBe(first);
    expect(
      fixture.hooks.loadShard(
        fixture.hooks.resolve(
          `${LOCALE_SHARD_NAMESPACE}:de/0`,
        ) as ResolveResult,
      )!.contents,
    ).toBe(getLocaleModule({ "Only B": "Nur B", Shared: "Geteilt" }));
  });

  test("is still an esbuild plugin: its name and setup alone, its handle kept apart", () => {
    const fixture: PluginFixture = pluginFixture();

    expect(Object.keys(fixture.plugin).sort()).toEqual(["name", "setup"]);
    expect(fixture.handle.importer).toBe(fixture.importer);
    expect(fixture.handle.readFallback()).toEqual(PLUGIN_ENGLISH);
    expect(fixture.hooks.resolvers).toBe(1);

    const plain: RuntimeLocalesPlugin = createRuntimeLocalesPlugin({
      localesDirectory: fixture.locales,
      fallbackLanguage: "en",
    });

    expect(getLocaleAreasHandle(plain)).toBeUndefined();
    expect(hooksOf(plain).resolvers).toBe(0);
    expect(getLocaleAreasHandle(null)).toBeUndefined();
    expect(getLocaleAreasHandle("runtime-locales")).toBeUndefined();
  });

  test("refuses areas it cannot plan by", () => {
    const fixture: PluginFixture = pluginFixture();
    const make: (areas: unknown) => RuntimeLocalesPlugin = (
      areas: unknown,
    ): RuntimeLocalesPlugin => {
      return createRuntimeLocalesPlugin({
        localesDirectory: fixture.locales,
        fallbackLanguage: "en",
        areas: areas as never,
      });
    };

    expect(() => {
      return make("src/App.tsx");
    }).toThrow('"areas" must be an object');
    expect(() => {
      return make({ importer: "src/App.tsx" });
    }).toThrow("areas.importer");
    expect(() => {
      return make({ importer: fixture.importer, minimumSharedBytes: -1 });
    }).toThrow('"areas.minimumSharedBytes" must be a whole number');
    expect(() => {
      return make({
        importer: fixture.importer,
        dataSources: { directories: [] },
      });
    }).toThrow(
      '"areas.dataSources.directories" must list at least one directory',
    );
    expect(() => {
      return make({
        importer: fixture.importer,
        dataSources: { directories: [fixture.root], except: fixture.root },
      });
    }).toThrow('"areas.dataSources.except" must be a list');
    expect(() => {
      return make({
        importer: fixture.importer,
        dataSources: { directories: ["server"] },
      });
    }).toThrow("areas.dataSources");
    expect(
      getLocaleAreasHandle(
        make({ importer: fixture.importer, minimumSharedBytes: 0 }),
      )!.minimumSharedBytes,
    ).toBe(0);
  });
});

describe("planLocaleAreas: a build's plan, read from a first build that writes nothing", () => {
  // A build of the plugin fixture: its entry's chunk holds src/App.ts, which loads two areas.
  function fixtureBuild(fixture: PluginFixture): {
    metafile: LocaleAreaMetafile;
    outputFiles: Array<{ path: string; text: string }>;
  } {
    const bundle: FakeBundle = {
      inputs: {
        "src/Index.ts": [statically("src/App.ts")],
        "src/App.ts": [
          importOf("./Areas/A", "src/Areas/A.ts"),
          importOf("./Areas/B", "src/Areas/B.ts"),
        ],
      },
      outputs: {
        "dist/Index.js": {
          entryPoint: "src/Index.ts",
          inputs: ["src/Index.ts", "src/App.ts"],
          imports: [lazily("dist/A.js"), lazily("dist/B.js")],
          code: 'l("./Areas/A",()=>import("./A.js"));l("./Areas/B",()=>import("./B.js"));t("Home");',
        },
        "dist/A.js": {
          entryPoint: "src/Areas/A.ts",
          inputs: ["src/Areas/A.ts"],
          code: 'export default["Only A","Shared",`{{count}} file`];',
        },
        "dist/B.js": {
          entryPoint: "src/Areas/B.ts",
          inputs: ["src/Areas/B.ts"],
          code: 'export default["Only B","Shared"];',
        },
      },
    };

    return {
      metafile: metafileOf(bundle),
      outputFiles: Object.entries(bundle.outputs).map(
        ([name, output]: [string, FakeOutput]) => {
          return { path: path.join(fixture.root, name), text: output.code };
        },
      ),
    };
  }

  test("builds the bundle once without writing it, each locale empty, and hands the plugin the plan", async () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");
    const seen: Array<{ options: Record<string, unknown>; german: string }> =
      [];
    const esbuild: {
      build: (options: Record<string, unknown>) => Promise<unknown>;
    } = {
      build: async (options: Record<string, unknown>): Promise<unknown> => {
        seen.push({
          options,
          german: fixture.hooks.load(german)!.contents as string,
        });
        return fixtureBuild(fixture);
      },
    };

    const plan: LocaleAreaPlan | null = await planLocaleAreas(esbuild, {
      plugins: [
        {
          name: "other",
          setup: (): void => {
            // A plugin that asks for nothing.
          },
        },
        fixture.plugin,
      ],
      entryPoints: ["src/Index.ts"],
      absWorkingDir: fixture.root,
      write: true,
      logLevel: "info",
    });

    expect(seen).toHaveLength(1);
    expect(seen[0]!.german).toBe("export default {};\n");
    expect(seen[0]!.options).toMatchObject({
      write: false,
      metafile: true,
      logLevel: "error",
      entryPoints: ["src/Index.ts"],
    });
    expect(plan!.areas).toEqual(["./Areas/A", "./Areas/B"]);
    expect(shardsOf(plan!)).toEqual([
      {
        name: "A",
        areas: ["./Areas/A"],
        sentences: ["Only A", "Shared", "{{count}} file"],
      },
      { name: "B", areas: ["./Areas/B"], sentences: ["Only B", "Shared"] },
    ]);
    // "Home": spelled by the entry, and by the server's code (dataSources).
    expect([plan!.coreSentences, plan!.dataSentences]).toEqual([1, 0]);
    expect(
      evaluateLocaleModule(fixture.hooks.load(german)!.contents as string)
        .areaShards,
    ).toEqual({
      "./Areas/A": [`${LOCALE_SHARD_NAMESPACE}:de/0`],
      "./Areas/B": [`${LOCALE_SHARD_NAMESPACE}:de/1`],
    });
  });

  test("leaves the plugin shipping each language whole when the first build fails", async () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");

    await expect(
      planLocaleAreas(
        {
          build: async (): Promise<unknown> => {
            throw new Error("The analysis build failed");
          },
        },
        {
          plugins: [fixture.plugin],
          entryPoints: ["src/Index.ts"],
          absWorkingDir: fixture.root,
        },
      ),
    ).rejects.toThrow("The analysis build failed");
    expect(fixture.hooks.load(german)!.contents).toBe(
      getLocaleModule(fixture.shipped),
    );
  });

  test("is nothing for a build no plugin asks for, and refuses two plugins asking or more than one entry", async () => {
    const fixture: PluginFixture = pluginFixture();
    let builds: number = 0;
    const esbuild: { build: () => Promise<unknown> } = {
      build: async (): Promise<unknown> => {
        builds++;
        return fixtureBuild(fixture);
      },
    };

    await expect(
      planLocaleAreas(esbuild, { plugins: [], entryPoints: ["src/Index.ts"] }),
    ).resolves.toBeNull();
    await expect(
      planLocaleAreas(esbuild, { entryPoints: ["src/Index.ts"] }),
    ).resolves.toBeNull();

    const second: PluginFixture = pluginFixture();

    await expect(
      planLocaleAreas(esbuild, {
        plugins: [fixture.plugin, second.plugin],
        entryPoints: ["src/Index.ts"],
      }),
    ).rejects.toThrow(
      "more than one locales plugin of the build asks for areas",
    );
    await expect(
      planLocaleAreas(esbuild, {
        plugins: [fixture.plugin],
        entryPoints: ["src/Index.ts", "src/Other.ts"],
      }),
    ).rejects.toThrow("the build needs one entry point, named by its path");
    await expect(
      planLocaleAreas(esbuild, {
        plugins: [fixture.plugin],
        entryPoints: [{ in: "src/Index.ts", out: "Index" }],
      }),
    ).rejects.toThrow("the build needs one entry point, named by its path");
    expect(builds).toBe(0);
  });
});

/*
 * build() of a frontend of the Dashboard's shape, in a child process: its
 * entry holds src/App.ts, which loads three areas lazily and names two of
 * them in a withLocaleArea of its own, and its server spells a sentence
 * one area spells too. German's words are long, and unlike, so each part
 * is large enough to be compressed and its compression tells brotli's
 * qualities apart.
 */
function germanFor(label: string): string {
  return `${label}: ${Array.from(
    { length: 80 },
    (_: unknown, index: number) => {
      return crypto
        .createHash("sha256")
        .update(`${label} ${index}`)
        .digest("hex")
        .slice(0, 9);
    },
  ).join(" ")}`;
}

const FIXTURE_SENTENCES: Array<string> = [
  "Home",
  "Only A",
  "Only B",
  "Only C",
  "Shared AB",
  "From the server",
  "Never spelled",
];

interface FixtureRun {
  ok: boolean;
  output: string;
  outdir: string;
  dist: Array<string>;
  root: string;
}

/*
 * French, for a build that sets each language's words (#12409): each
 * sentence with a colon, which French sets apart from the word before it.
 */
function frenchFor(label: string): string {
  return `${label} : mot`;
}

interface FixtureOptions {
  // Ship French too.
  french?: boolean;
  // The plugin's setsNoBreakSpaces.
  setsNoBreakSpaces?: boolean;
}

function buildFixture(
  nodeEnvironment: string,
  options: FixtureOptions = {},
): FixtureRun {
  const root: string = makeTemporaryDirectory();
  const outdir: string = path.join(root, "public", "dist");
  const english: Record<string, string> = {};
  const german: Record<string, string> = {};
  const french: Record<string, string> = {};

  for (const sentence of FIXTURE_SENTENCES) {
    english[sentence] = sentence;
    german[sentence] = germanFor(sentence);
    french[sentence] = frenchFor(sentence);
  }

  write(root, "src/Locales/en.json", JSON.stringify(english));
  write(root, "src/Locales/de.json", JSON.stringify(german));

  if (options.french) {
    write(root, "src/Locales/fr.json", JSON.stringify(french));
  }
  write(
    root,
    "src/Index.ts",
    [
      'import en from "./Locales/en.json";',
      'import { app } from "./App";',
      "export const english: unknown = en;",
      "export { app };",
      "export const load = (code: string): Promise<unknown> => {",
      "  return import(`./Locales/${code}.json`);",
      "};",
      "",
    ].join("\n"),
  );
  write(
    root,
    "src/App.ts",
    [
      "const opened: Array<string> = [];",
      "function withLocaleArea<T>(area: string, load: () => Promise<T>): Promise<T> {",
      "  opened.push(area);",
      "  return load();",
      "}",
      "export const app = {",
      "  opened,",
      '  words: ["Home"],',
      '  a: () => withLocaleArea("./Areas/A", () => import("./Areas/A")),',
      '  b: () => withLocaleArea("./Areas/B", () => import("./Areas/B")),',
      '  c: () => import("./Areas/C"),',
      "};",
      "",
    ].join("\n"),
  );
  write(
    root,
    "src/Areas/A.ts",
    'export const words: Array<string> = ["Only A", "Shared AB"];\n',
  );
  write(
    root,
    "src/Areas/B.ts",
    'export const words: Array<string> = ["Only B", "Shared AB", "From the server"];\n',
  );
  write(
    root,
    "src/Areas/C.ts",
    'export const words: Array<string> = ["Only C"];\n',
  );
  write(
    root,
    "server/Api.ts",
    'export const message: string = "From the server";\n',
  );

  const script: string = `
    const path = require("path");
    const { createConfig, build } = require(${JSON.stringify(ESBUILD_CONFIG)});
    const { createRuntimeLocalesPlugin } = require(${JSON.stringify(ESBUILD_LOCALES)});
    const root = process.cwd();
    const config = createConfig({
      serviceName: "Fixture",
      publicPath: "/fixture/dist/",
      entryPoint: path.join(root, "src", "Index.ts"),
      outdir: ${JSON.stringify(outdir)},
      additionalPlugins: [
        createRuntimeLocalesPlugin({
          localesDirectory: path.join(root, "src", "Locales"),
          fallbackLanguage: "en",
          areas: {
            importer: path.join(root, "src", "App.ts"),
            dataSources: { directories: [path.join(root, "server")] },
          },
          setsNoBreakSpaces: ${JSON.stringify(Boolean(options.setsNoBreakSpaces))},
        }),
      ],
    });

    build(config, "Fixture").then(function () {
      process.exit(0);
    });
  `;
  const environment: Record<string, string> = {};

  for (const key of Object.keys(process.env)) {
    const value: string | undefined = process.env[key];

    if (typeof value === "string") {
      environment[key] = value;
    }
  }

  delete environment["analyze"];
  environment["NODE_ENV"] = nodeEnvironment;

  const result: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    ["-e", script],
    { cwd: root, encoding: "utf8", env: environment },
  );

  return {
    ok: result.status === 0,
    output: `${result.stdout}${result.stderr}`,
    outdir,
    dist: fs.existsSync(outdir) ? fs.readdirSync(outdir).sort() : [],
    root,
  };
}

/*
 * A language's chunk as a browser loads it, in a child process: its
 * default export, and the words each area's shards hold, together.
 */
function loadLanguage(
  run: FixtureRun,
  file: string,
): {
  core: Record<string, string>;
  areas: Record<string, Record<string, string>> | null;
  // The module's noBreakSpacesSet; undefined, which toEqual ignores, without one.
  noBreakSpacesSet?: unknown;
  // What a shard exports beside its words: nothing.
  shardExports?: Array<string>;
} {
  const copy: string = path.join(run.root, "loaded");

  fs.mkdirSync(copy, { recursive: true });

  for (const name of run.dist) {
    if (name.endsWith(".js")) {
      fs.writeFileSync(
        path.join(copy, name),
        fs
          .readFileSync(path.join(run.outdir, name), "utf8")
          // Chunks import each other through publicPath; relative, node finds them.
          .split('"/fixture/dist/')
          .join('"./'),
      );
    }
  }

  fs.writeFileSync(path.join(copy, "package.json"), '{"type":"module"}');

  const script: string = `
    const url = require("url");
    (async function () {
      const language = await import(url.pathToFileURL(${JSON.stringify(path.join(copy, file))}).href);
      let areas = null;
      const shardExports = new Set();
      if (language.${AREA_SHARDS_EXPORT}) {
        areas = {};
        for (const [area, loaders] of Object.entries(language.${AREA_SHARDS_EXPORT})) {
          areas[area] = {};
          for (const load of loaders) {
            const shard = await load();
            Object.assign(areas[area], shard.default);
            for (const name of Object.keys(shard)) {
              if (name !== "default") {
                shardExports.add(name);
              }
            }
          }
        }
      }
      console.log(JSON.stringify({
        core: language.default,
        areas: areas,
        noBreakSpacesSet: language.${NO_BREAK_SPACES_SET_EXPORT},
        shardExports: shardExports.size > 0 ? Array.from(shardExports) : undefined,
      }));
    })();
  `;
  const output: string = childProcess
    .execFileSync(process.execPath, ["-e", script], { encoding: "utf8" })
    .trim();
  const lines: Array<string> = output.split("\n");

  return JSON.parse(lines[lines.length - 1] as string);
}

function germanOf(...sentences: Array<string>): Record<string, string> {
  const words: Record<string, string> = {};

  for (const sentence of sentences) {
    words[sentence] = germanFor(sentence);
  }

  return words;
}

function brotliAt(bytes: Buffer, quality: number): Buffer {
  return zlib.brotliCompressSync(bytes, {
    params: {
      [zlib.constants.BROTLI_PARAM_QUALITY]: quality,
      [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
      [zlib.constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  });
}

describe("build(): a frontend whose locales plugin asks for areas", () => {
  test(
    "a production build ships German in parts: a core, and a shard for each area src/App.ts names, compressed as German was whole",
    () => {
      const run: FixtureRun = buildFixture("production");

      expect([run.ok, run.output.includes("build completed")]).toEqual([
        true,
        true,
      ]);
      expect(run.output).toContain(
        "🌐 Fixture languages: 4 of 7 sentences load first (1 as data the server can send), the rest in 2 shards for 2 areas; ./Areas/C loads its words with them: src/App.ts does not load it with its words (withLocaleArea)",
      );

      const core: string | undefined = run.dist.find((name: string) => {
        return GERMAN_CORE_FILE.test(name);
      });
      const shards: Array<string> = run.dist.filter((name: string) => {
        return GERMAN_SHARD_FILE.test(name);
      });

      expect(core).toBeDefined();
      expect(
        shards.map((name: string) => {
          return name.replace(/-[A-Z0-9]{8}\.js$/, "");
        }),
      ).toEqual(["de.A", "de.B"]);

      expect(loadLanguage(run, core as string)).toEqual({
        core: germanOf("Home", "Only C", "From the server", "Never spelled"),
        areas: {
          "./Areas/A": germanOf("Only A", "Shared AB"),
          "./Areas/B": germanOf("Only B", "Shared AB"),
        },
      });

      /*
       * The core a first load waits for as hard as brotli can; each shard
       * as German was compressed whole, a large file (esbuild-precompress.js).
       */
      const coreBytes: Buffer = fs.readFileSync(
        path.join(run.outdir, core as string),
      );

      expect(brotliAt(coreBytes, 9).equals(brotliAt(coreBytes, 11))).toBe(
        false,
      );
      expect(
        fs
          .readFileSync(path.join(run.outdir, `${core}.br`))
          .equals(brotliAt(coreBytes, 11)),
      ).toBe(true);

      for (const shard of shards) {
        const bytes: Buffer = fs.readFileSync(path.join(run.outdir, shard));

        expect(bytes.length).toBeGreaterThanOrEqual(1024);
        expect(brotliAt(bytes, 9).equals(brotliAt(bytes, 11))).toBe(false);
        expect(
          fs
            .readFileSync(path.join(run.outdir, `${shard}.br`))
            .equals(brotliAt(bytes, 9)),
        ).toBe(true);
      }
    },
    BUILD_TIMEOUT_MS,
  );

  /*
   * #12409: the words are set before the language is cut, so the core and
   * each shard read as the language would whole; the language's module says
   * so, and its shards, which the page reads only through it, say nothing.
   */
  test(
    "a production build that sets the words sets the core and every shard, and says so in the language's module",
    () => {
      const run: FixtureRun = buildFixture("production", {
        french: true,
        setsNoBreakSpaces: true,
      });

      expect([run.ok, run.output.includes("build completed")]).toEqual([
        true,
        true,
      ]);

      const frenchCore: string | undefined = run.dist.find((name: string) => {
        return FRENCH_CORE_FILE.test(name);
      });

      expect(frenchCore).toBeDefined();

      const frenchOf: (
        ...sentences: Array<string>
      ) => Record<string, string> = (
        ...sentences: Array<string>
      ): Record<string, string> => {
        const words: NoBreakLocaleTree = {};

        for (const sentence of sentences) {
          words[sentence] = frenchFor(sentence);
        }

        return withNoBreakSpacesInLocale({
          locale: words,
          language: "fr",
          english: {},
        }) as Record<string, string>;
      };

      expect(frenchOf("Home")).toEqual({ Home: "Home\u00A0: mot" });
      expect(loadLanguage(run, frenchCore as string)).toEqual({
        core: frenchOf("Home", "Only C", "From the server", "Never spelled"),
        areas: {
          "./Areas/A": frenchOf("Only A", "Shared AB"),
          "./Areas/B": frenchOf("Only B", "Shared AB"),
        },
        noBreakSpacesSet: true,
      });

      // German has nothing to set, and says the build set it all the same.
      const germanCore: string | undefined = run.dist.find((name: string) => {
        return GERMAN_CORE_FILE.test(name);
      });

      expect(loadLanguage(run, germanCore as string)).toEqual({
        core: germanOf("Home", "Only C", "From the server", "Never spelled"),
        areas: {
          "./Areas/A": germanOf("Only A", "Shared AB"),
          "./Areas/B": germanOf("Only B", "Shared AB"),
        },
        noBreakSpacesSet: true,
      });
    },
    BUILD_TIMEOUT_MS,
  );

  test(
    "a development build ships German whole, as it did",
    () => {
      const run: FixtureRun = buildFixture("development");

      expect([run.ok, run.output.includes("build completed")]).toEqual([
        true,
        true,
      ]);
      expect(run.output).not.toContain("languages:");

      const core: string | undefined = run.dist.find((name: string) => {
        return GERMAN_CORE_FILE.test(name);
      });

      expect(
        run.dist.filter((name: string) => {
          return name.startsWith("de.");
        }),
      ).toEqual([]);
      expect(loadLanguage(run, core as string)).toEqual({
        core: germanOf(...FIXTURE_SENTENCES),
        areas: null,
      });
    },
    BUILD_TIMEOUT_MS,
  );
});
