import { afterAll, describe, expect, jest, test } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";
import postcss, {
  AtRule,
  ChildNode,
  Container,
  Declaration,
  Rule,
} from "postcss";
import {
  addClassNames,
  loadPlayCdn,
  playCdnCss,
  unloadPlayCdn,
} from "../Helpers/TailwindPlayCdn";

/*
 * The frontends' Tailwind stylesheet, built with their bundles (#12407):
 * Common/UI/esbuild-tailwind.js reads the files a bundle is made of and its
 * views, expands the classes code declares it puts together, compiles the
 * stylesheet with the frontend's config, and writes it beside the bundle
 * under a name of its content. esbuild-config.js's build() and watch() call
 * it; App/FeatureSet/Frontend links what it writes.
 *
 * The stylesheet replaces Tailwind's Play CDN runtime, so what it holds for
 * a class is held to what the runtime writes for it, in jsdom, as a page
 * runs it (Helpers/TailwindPlayCdn).
 */

interface Metafile {
  inputs: Record<string, unknown>;
}

interface ReadResult {
  candidates: Array<string>;
  declared: Array<string>;
}

interface WrittenStylesheet {
  fileName: string;
  filePath: string;
}

interface BuiltStylesheet extends WrittenStylesheet {
  files: number;
  bytes: number;
  gzipBytes: number;
  milliseconds: number;
  describe: () => string;
}

interface TailwindOptions {
  config: Record<string, unknown>;
  views?: Array<string> | undefined;
}

interface EsbuildPlugin {
  name: string;
  setup: (build: {
    onEnd: (
      callback: (result: {
        errors: Array<unknown>;
        metafile?: Metafile | undefined;
      }) => Promise<void> | void,
    ) => void;
  }) => void;
}

interface EsbuildTailwindModule {
  TAILWIND_INPUT_CSS: string;
  RUNTIME_BROWSERS: Array<string>;
  STYLESHEET_FILE_PATTERN: RegExp;
  DECLARATION_MARKER: string;
  COMMON_PARTIALS_DIRECTORY: string;
  getStylesheetFileName: (css: string) => string;
  getContentFiles: (
    metafile: Metafile | undefined,
    workingDirectory: string,
  ) => Array<string>;
  getViewFiles: (directories: Array<string>) => Array<string>;
  getViewDirectories: (tailwind: TailwindOptions | undefined) => Array<string>;
  decodeMarkupEntities: (content: string) => string;
  splitAtTopLevel: (text: string, separator: string) => Array<string>;
  expandBraces: (template: string) => Array<string>;
  getDeclaredClasses: (content: string) => Array<string>;
  getInertFocusRingTwins: (candidates: Array<string>) => Array<string>;
  readFiles: (
    files: Array<string>,
    extract: (line: string) => Array<string>,
  ) => ReadResult;
  createExtractor: () => (line: string) => Array<string>;
  extractCandidates: (
    files: Array<string>,
  ) => Promise<{ candidates: Set<string>; declared: Set<string> }>;
  getStylesheetCandidates: (read: {
    candidates: Iterable<string>;
    declared: Iterable<string>;
  }) => Set<string>;
  getCompileConfig: (
    config: Record<string, unknown>,
    candidates: Iterable<string>,
  ) => Record<string, unknown>;
  collapseCssWhitespace: (text: string) => string;
  minifyCssWhitespace: (css: string, postcssModule: typeof postcss) => string;
  compileStylesheet: (
    config: Record<string, unknown>,
    candidates: Iterable<string>,
  ) => Promise<string>;
  writeStylesheet: (outdir: string, css: string) => WrittenStylesheet;
  buildTailwindStylesheet: (data: {
    metafile: Metafile;
    workingDirectory: string;
    outdir: string;
    tailwind: TailwindOptions;
  }) => Promise<BuiltStylesheet>;
  createTailwindWatchPlugin: (data: {
    serviceName: string;
    workingDirectory: string;
    outdir: string;
    tailwind: TailwindOptions;
  }) => EsbuildPlugin;
}

/*
 * The module is the build's own plain JavaScript (esbuild-config.js
 * requires it), so it is required rather than imported.
 */
const ESBUILD_TAILWIND_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "UI",
  "esbuild-tailwind.js",
);

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildTailwind: EsbuildTailwindModule = require(
  ESBUILD_TAILWIND_PATH,
) as EsbuildTailwindModule;

// The Dashboard's config, as its tailwind.config.js and index.ejs write it.
const DASHBOARD_CONFIG: Record<string, unknown> = {
  darkMode: "class",
  theme: {
    extend: {
      fontFamily: {
        display: ["Inter", "sans-serif"],
        body: ["Inter", "sans-serif"],
      },
    },
  },
};

const temporaryRoots: Array<string> = [];

const makeTemporaryDirectory: () => string = (): string => {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-esbuild-tailwind-"),
  );

  temporaryRoots.push(directory);

  return directory;
};

const writeFile: (filePath: string, content: string) => string = (
  filePath: string,
  content: string,
): string => {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content);

  return filePath;
};

afterAll(() => {
  for (const directory of temporaryRoots) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

describe("the stylesheet's file name", () => {
  test("is tailwind- and the first twelve hex digits of its content's SHA-256, upper-cased, as esbuild names a chunk", () => {
    const name: string = EsbuildTailwind.getStylesheetFileName(".a{color:red}");

    expect(name).toMatch(EsbuildTailwind.STYLESHEET_FILE_PATTERN);
    expect(name).toBe(
      `tailwind-${crypto
        .createHash("sha256")
        .update(".a{color:red}")
        .digest("hex")
        .slice(0, 12)
        .toUpperCase()}.css`,
    );
    // Content-hashed, as the App's static files and Nginx know a chunk.
    expect(name).toMatch(/-[A-Z0-9]{8,}\.(js|css)$/);
  });

  test("changes with the content, and only with it", () => {
    expect(EsbuildTailwind.getStylesheetFileName(".a{}")).toBe(
      EsbuildTailwind.getStylesheetFileName(".a{}"),
    );
    expect(EsbuildTailwind.getStylesheetFileName(".a{}")).not.toBe(
      EsbuildTailwind.getStylesheetFileName(".b{}"),
    );
  });

  test("is never the runtime's, nor a lower-case name the build did not write", () => {
    expect(
      EsbuildTailwind.STYLESHEET_FILE_PATTERN.test("tailwind-3.4.5.js"),
    ).toBe(false);
    expect(
      EsbuildTailwind.STYLESHEET_FILE_PATTERN.test("tailwind-0123456789ab.css"),
    ).toBe(false);
    expect(
      EsbuildTailwind.STYLESHEET_FILE_PATTERN.test("tailwind-0123456789AB.css"),
    ).toBe(true);
  });
});

describe("the files Tailwind reads", () => {
  test("are the bundle's scripts and stylesheets, never JSON, images or a plugin's virtual module", () => {
    const files: Array<string> = EsbuildTailwind.getContentFiles(
      {
        inputs: {
          "src/Index.tsx": {},
          "../../../Common/UI/Components/Button/Button.tsx": {},
          "../../../Common/node_modules/react-dom/cjs/react-dom.production.min.js":
            {},
          "../../../Common/UI/Styles/Theme.css": {},
          "src/Utils/Helpers.mjs": {},
          "src/Utils/Plain.cjs": {},
          "src/Locales/en.json": {},
          "src/Images/logo.svg": {},
          "locales:en": {},
          "<runtime>": {},
        },
      },
      "/repository/packages/App/FeatureSet/Dashboard",
    );

    expect(files).toEqual(
      [
        "/repository/packages/App/FeatureSet/Dashboard/src/Index.tsx",
        "/repository/packages/Common/UI/Components/Button/Button.tsx",
        "/repository/packages/Common/node_modules/react-dom/cjs/react-dom.production.min.js",
        "/repository/packages/Common/UI/Styles/Theme.css",
        "/repository/packages/App/FeatureSet/Dashboard/src/Utils/Helpers.mjs",
        "/repository/packages/App/FeatureSet/Dashboard/src/Utils/Plain.cjs",
      ].sort(),
    );
  });

  test("are none for a build with no metafile", () => {
    expect(EsbuildTailwind.getContentFiles(undefined, "/repository")).toEqual(
      [],
    );
  });

  test("include every view under the frontend's views and Common's partials", () => {
    const root: string = makeTemporaryDirectory();
    const views: string = path.join(root, "views");

    writeFile(path.join(views, "index.ejs"), "<div></div>");
    writeFile(path.join(views, "Partials", "head.ejs"), "<div></div>");
    writeFile(path.join(views, "notes.txt"), "not a view");

    expect(
      EsbuildTailwind.getViewFiles([views, path.join(root, "nowhere")]),
    ).toEqual([
      path.join(views, "Partials", "head.ejs"),
      path.join(views, "index.ejs"),
    ]);

    expect(
      EsbuildTailwind.getViewDirectories({ config: {}, views: [views] }),
    ).toEqual([views, EsbuildTailwind.COMMON_PARTIALS_DIRECTORY]);
    expect(EsbuildTailwind.getViewDirectories(undefined)).toEqual([
      EsbuildTailwind.COMMON_PARTIALS_DIRECTORY,
    ]);
    // The partials every index.ejs includes: the theme, the failure card, the stylesheet's own.
    expect(
      fs.existsSync(
        path.join(
          EsbuildTailwind.COMMON_PARTIALS_DIRECTORY,
          "EntryLoadFailure.ejs",
        ),
      ),
    ).toBe(true);
    expect(
      fs.existsSync(
        path.join(
          EsbuildTailwind.COMMON_PARTIALS_DIRECTORY,
          "TailwindStylesheet.ejs",
        ),
      ),
    ).toBe(true);
  });
});

describe("classes code declares it puts together", () => {
  test("a range is every number from its start to its end, both included", () => {
    expect(EsbuildTailwind.expandBraces("md:col-span-{1..3}")).toEqual([
      "md:col-span-1",
      "md:col-span-2",
      "md:col-span-3",
    ]);
    expect(EsbuildTailwind.expandBraces("w-{20..26..2}")).toEqual([
      "w-20",
      "w-22",
      "w-24",
      "w-26",
    ]);
  });

  test("a range in rem steps is written as a template literal writes the number", () => {
    expect(
      EsbuildTailwind.expandBraces(
        "[@container(max-width:{18.75..45..8.75}rem)]:block",
      ),
    ).toEqual([
      "[@container(max-width:18.75rem)]:block",
      "[@container(max-width:27.5rem)]:block",
      "[@container(max-width:36.25rem)]:block",
      "[@container(max-width:45rem)]:block",
    ]);
    // As the grid writes its width: `${10 + 8.75 * 2}` is "27.5".
    expect(`${10 + 8.75 * 2}`).toBe("27.5");
  });

  test("alternatives are each alternative, in order, and every group multiplies", () => {
    expect(EsbuildTailwind.expandBraces("{sm,lg}:pt-{0,4}")).toEqual([
      "sm:pt-0",
      "sm:pt-4",
      "lg:pt-0",
      "lg:pt-4",
    ]);
    expect(EsbuildTailwind.expandBraces("{a,b-{1..2}}")).toEqual([
      "a",
      "b-1",
      "b-2",
    ]);
  });

  test("an alternative's own commas, inside brackets or parentheses, are kept", () => {
    expect(
      EsbuildTailwind.expandBraces(
        "[@container(min-width:{20..22..2}rem)]:{grid,grid-cols-[minmax(0,1fr)_auto]}",
      ),
    ).toEqual([
      "[@container(min-width:20rem)]:grid",
      "[@container(min-width:20rem)]:grid-cols-[minmax(0,1fr)_auto]",
      "[@container(min-width:22rem)]:grid",
      "[@container(min-width:22rem)]:grid-cols-[minmax(0,1fr)_auto]",
    ]);
    expect(
      EsbuildTailwind.splitAtTopLevel("a,[b,c],(d,e),{f,g},h", ","),
    ).toEqual(["a", "[b,c]", "(d,e)", "{f,g}", "h"]);
  });

  test("a class without a group is itself", () => {
    expect(EsbuildTailwind.expandBraces("basis-[4.8em]")).toEqual([
      "basis-[4.8em]",
    ]);
  });

  test("a group that says nothing, or never closes, fails the build rather than drop classes", () => {
    for (const template of [
      "h-{8}",
      "h-{8,}",
      "h-{,8}",
      "h-{8..1}",
      "h-{1..8..0}",
      "h-{1..8",
      "h-1..8}",
    ]) {
      expect(() => {
        return EsbuildTailwind.expandBraces(template);
      }).toThrow(/tailwind-runtime-classes/);
    }
  });

  test("are read from each line that holds the marker, in any comment", () => {
    const content: string = [
      "const a: string = `md:col-span-${n}`;",
      "// tailwind-runtime-classes: md:col-span-{1..2} md:grid-cols-{1..2}",
      "/* tailwind-runtime-classes: h-{4,8} */",
      " * tailwind-runtime-classes: [@container(min-width:36rem)]:{max-w-80,flex-none}",
      "<%# tailwind-runtime-classes: p-{1..2} -%>",
    ].join("\n");

    expect(EsbuildTailwind.getDeclaredClasses(content)).toEqual([
      "md:col-span-1",
      "md:col-span-2",
      "md:grid-cols-1",
      "md:grid-cols-2",
      "h-4",
      "h-8",
      "[@container(min-width:36rem)]:max-w-80",
      "[@container(min-width:36rem)]:flex-none",
      "p-1",
      "p-2",
    ]);
    expect(EsbuildTailwind.getDeclaredClasses("const a = 1;")).toEqual([]);
    expect(EsbuildTailwind.DECLARATION_MARKER).toBe(
      "tailwind-runtime-classes:",
    );
  });

  test("each focus-visible: class has its twin for a locked button's wrapper", () => {
    expect(
      EsbuildTailwind.getInertFocusRingTwins([
        "focus-visible:ring-2",
        "focus-visible:ring-offset-2",
        "focus:outline-none",
        "md:focus-visible:ring-2",
      ]),
    ).toEqual([
      "group-focus-visible/inert:ring-2",
      "group-focus-visible/inert:ring-offset-2",
    ]);
  });
});

describe("reading the files", () => {
  test("finds what Tailwind finds, a view's class with its entities read, and what code declares", () => {
    const root: string = makeTemporaryDirectory();
    const script: string = writeFile(
      path.join(root, "Component.tsx"),
      [
        'const Component = () => <div className="flex md:grid gap-x-4 [@container(min-width:44rem)]:grid-cols-[minmax(0,1fr)_auto]" />;',
        "const span: string = `md:col-span-${count}`; // tailwind-runtime-classes: md:col-span-{1..2}",
        // A line read once already adds nothing, in this file or another.
        'const Component = () => <div className="flex md:grid gap-x-4 [@container(min-width:44rem)]:grid-cols-[minmax(0,1fr)_auto]" />;',
      ].join("\n"),
    );
    const view: string = writeFile(
      path.join(root, "index.ejs"),
      '<div class="<%= on ? &quot;bg-gray-50&quot; : &#39;text-sm&#39; %> h-full"></div>',
    );

    const read: ReadResult = EsbuildTailwind.readFiles(
      [script, view],
      EsbuildTailwind.createExtractor(),
    );

    expect(read.candidates).toEqual(
      expect.arrayContaining([
        "flex",
        "md:grid",
        "gap-x-4",
        "[@container(min-width:44rem)]:grid-cols-[minmax(0,1fr)_auto]",
        "bg-gray-50",
        "text-sm",
        "h-full",
      ]),
    );
    // Put together where it runs: spelled out nowhere, but declared.
    expect(read.candidates).not.toContain("md:col-span-1");
    expect(read.declared).toEqual(["md:col-span-1", "md:col-span-2"]);
  });

  test("reads the same from one thread or a few", async () => {
    const root: string = makeTemporaryDirectory();
    const small: string = writeFile(
      path.join(root, "small.ts"),
      'export const a: string = "ml-3 dark:bg-gray-900"; // tailwind-runtime-classes: h-{4,8}\n',
    );
    // Over the size the files are read in threads at: one big file of distinct lines.
    const big: string = path.join(root, "big.js");
    const stream: Array<string> = [];

    for (let index: number = 0; index < 215000; index++) {
      stream.push(`const value${index} = "pt-${index % 7} w-[${index}px]";`);
    }

    writeFile(big, stream.join("\n"));
    expect(fs.statSync(big).size).toBeGreaterThan(8 * 1024 * 1024);

    const threaded: { candidates: Set<string>; declared: Set<string> } =
      await EsbuildTailwind.extractCandidates([small, big]);
    const single: ReadResult = EsbuildTailwind.readFiles(
      [small, big],
      EsbuildTailwind.createExtractor(),
    );

    expect(Array.from(threaded.candidates).sort()).toEqual(
      single.candidates.slice().sort(),
    );
    expect(Array.from(threaded.declared).sort()).toEqual(
      single.declared.slice().sort(),
    );
    expect(threaded.candidates.has("w-[214999px]")).toBe(true);
    expect(threaded.declared.has("h-8")).toBe(true);
  }, 120000);

  test("the stylesheet is compiled for what the files spell out, what they declare and the focus ring twins", () => {
    const candidates: Set<string> = EsbuildTailwind.getStylesheetCandidates({
      candidates: ["flex", "focus-visible:ring-2"],
      declared: ["md:col-span-2", "focus-visible:ring-offset-2"],
    });

    expect(Array.from(candidates).sort()).toEqual(
      [
        "flex",
        "focus-visible:ring-2",
        "focus-visible:ring-offset-2",
        "group-focus-visible/inert:ring-2",
        "group-focus-visible/inert:ring-offset-2",
        "md:col-span-2",
      ].sort(),
    );
  });
});

describe("compiling", () => {
  test("hands Tailwind the candidates as one string split at its spaces, with the frontend's config and the reading direction", () => {
    const config: Record<string, unknown> = EsbuildTailwind.getCompileConfig(
      DASHBOARD_CONFIG,
      new Set<string>(["md:grid", "flex", "ml-3"]),
    );
    const content: {
      files: Array<{ raw: string; extension: string }>;
      extract: Record<string, (content: string) => Array<string>>;
    } = config["content"] as {
      files: Array<{ raw: string; extension: string }>;
      extract: Record<string, (content: string) => Array<string>>;
    };

    expect(content.files).toEqual([
      { raw: "flex md:grid ml-3", extension: "oneuptimecandidates" },
    ]);
    expect(
      content.extract["oneuptimecandidates"]!("flex md:grid ml-3"),
    ).toEqual(["flex", "md:grid", "ml-3"]);
    expect(config["darkMode"]).toBe("class");
    expect(config["theme"]).toEqual(DASHBOARD_CONFIG["theme"]);
    expect(config["corePlugins"]).toEqual(
      expect.objectContaining({ margin: false, padding: false }),
    );
    expect(Array.isArray(config["plugins"])).toBe(true);
  });

  test("prefixes for the browsers the runtime prefixed for, from Tailwind's three layers", () => {
    expect(EsbuildTailwind.RUNTIME_BROWSERS).toEqual([
      "and_chr 114",
      "and_uc 15.5",
      "chrome 114",
      "chrome 113",
      "chrome 109",
      "edge 114",
      "firefox 114",
      "ios_saf 16.5",
      "ios_saf 16.4",
      "ios_saf 16.3",
      "ios_saf 16.1",
      "opera 99",
      "safari 16.5",
      "samsung 21",
    ]);
    expect(EsbuildTailwind.TAILWIND_INPUT_CSS).toBe(
      "@tailwind base;@tailwind components;@tailwind utilities;",
    );
  });

  test("Tailwind is the runtime's version, pinned exactly in Common's dev dependencies", () => {
    const common: string = path.resolve(__dirname, "..", "..");
    const packageJson: { devDependencies: Record<string, string> } = JSON.parse(
      fs.readFileSync(path.join(common, "package.json"), "utf8"),
    );
    const installed: { version: string } = JSON.parse(
      fs.readFileSync(
        path.join(common, "node_modules", "tailwindcss", "package.json"),
        "utf8",
      ),
    );

    expect(packageJson.devDependencies["tailwindcss"]).toBe("3.4.5");
    expect(installed.version).toBe("3.4.5");
    expect(packageJson.devDependencies["postcss"]).toBeDefined();
    expect(packageJson.devDependencies["autoprefixer"]).toBeDefined();
  });
});

/*
 * What the page used to get for a class, and what it gets now: the runtime,
 * run in jsdom with the Dashboard's config and the reading direction as the
 * Dashboard's index.ejs runs it, and the build, compiled for the same
 * classes. Left and right, dark mode, container queries, arbitrary values,
 * variants, opacity, importance and negative values.
 */
/*
 * A stylesheet as rules: each declaration under its selector and the
 * at-rules around it ("atoms"), and each rule's place, keyed by its
 * at-rules and its selectors in order of their text - so how a minifier
 * wrote the same rule does not count, and what each rule says, and which
 * comes after which, does. The runtime carries Tailwind's base layer
 * minified ahead of time ([type=search] for [type='search'], -.25em for
 * -0.25em, *,::after,::before for *,::before,::after), and the build
 * reads the same layer from Tailwind's own preflight.css.
 */
interface CssShape {
  atoms: Set<string>;
  blockKeys: Array<string>;
}

const cssShapeOf: (css: string) => CssShape = (css: string): CssShape => {
  const atoms: Set<string> = new Set<string>();
  const blockKeys: Array<string> = [];
  const collapse: (text: string) => string = (text: string): string => {
    return EsbuildTailwind.collapseCssWhitespace(text)
      .replace(/\[([\w-]+)=(["'])([\w-]*)\2\]/g, "[$1=$3]")
      .replace(/(^|[\s(,-])0\.(\d)/g, "$1.$2");
  };

  const visit: (container: Container, context: string) => void = (
    container: Container,
    context: string,
  ): void => {
    for (const node of container.nodes || []) {
      if (node.type === "atrule") {
        const atRule: AtRule = node as AtRule;
        const name: string = `@${atRule.name} ${collapse(atRule.params)}`;

        if (atRule.nodes) {
          visit(atRule, `${context}${name} `);
        }

        continue;
      }

      if (node.type !== "rule") {
        continue;
      }

      const rule: Rule = node as Rule;
      const selectors: Array<string> = rule.selectors.map(collapse);
      const declarations: Array<Declaration> = (rule.nodes || []).filter(
        (child: ChildNode): boolean => {
          return child.type === "decl";
        },
      ) as Array<Declaration>;

      blockKeys.push(`${context}| ${selectors.slice().sort().join(",")}`);

      for (const selector of selectors) {
        for (const declaration of declarations) {
          atoms.add(
            `${context}| ${selector} | ${declaration.prop}:${collapse(declaration.value)}${declaration.important ? " !important" : ""}`,
          );
        }
      }
    }
  };

  visit(postcss.parse(css), "");

  return { atoms, blockKeys };
};

/*
 * The rules `part` has that `whole` has in another order: the n-th rule
 * with a key in `part` is the n-th with that key in `whole`, and their
 * places in `whole` rise as they do in `part`.
 */
const rulesOutOfOrder: (part: CssShape, whole: CssShape) => Array<string> = (
  part: CssShape,
  whole: CssShape,
): Array<string> => {
  const places: Map<string, Array<number>> = new Map<string, Array<number>>();

  whole.blockKeys.forEach((key: string, index: number): void => {
    places.set(key, [...(places.get(key) || []), index]);
  });

  const seen: Map<string, number> = new Map<string, number>();
  const outOfOrder: Array<string> = [];
  let previous: number = -1;
  let previousKey: string = "(start)";

  for (const key of part.blockKeys) {
    const occurrence: number = seen.get(key) || 0;
    seen.set(key, occurrence + 1);

    const place: number | undefined = (places.get(key) || [])[occurrence];

    if (place === undefined) {
      continue;
    }

    if (place <= previous) {
      outOfOrder.push(`${key} (after ${previousKey})`);
    }

    previous = place;
    previousKey = key;
  }

  return outOfOrder;
};

describe("writing it compactly", () => {
  test.each([
    ["  a   b \n c  ", "a b c"],
    ["rgb(0 0 0 / 0.1)", "rgb(0 0 0 / 0.1)"],
    ['"Apple  Color\tEmoji", sans', '"Apple  Color\tEmoji", sans'],
    ["'a \\' b'  c", "'a \\' b' c"],
    // An escaped space and a hex escape's terminating space are kept.
    [".a\\ b  .c", ".a\\ b .c"],
    [".\\31 0", ".\\31 0"],
  ])("collapses %j to %j", (input: string, output: string) => {
    expect(EsbuildTailwind.collapseCssWhitespace(input)).toBe(output);
  });

  test("takes out comments and whitespace, and keeps the license comment", () => {
    const css: string = [
      "/*! tailwindcss v3.4.5 | MIT License */",
      "/* a note */",
      "*,",
      "::before {",
      "  box-sizing: border-box; /* 1 */",
      "  --tw-content: '';",
      "}",
      "@media (min-width: 640px) {",
      "  .sm\\:flex {",
      "    display: flex !important;",
      "  }",
      "}",
    ].join("\n");

    expect(EsbuildTailwind.minifyCssWhitespace(css, postcss)).toBe(
      "/*! tailwindcss v3.4.5 | MIT License*/*,::before{box-sizing:border-box;--tw-content:''}@media (min-width: 640px){.sm\\:flex{display:flex!important}}",
    );
  });
});

/*
 * What the page used to get for a class, and what it gets now: the runtime,
 * run in jsdom with the Dashboard's config and the reading direction as the
 * Dashboard's index.ejs runs it, and the build, compiled for the same
 * classes. Left and right, dark mode, container queries, arbitrary values,
 * variants, opacity, importance and negative values.
 */
describe("the stylesheet, beside what the runtime wrote", () => {
  const CLASSES: Array<string> = [
    "isolation-auto",
    "ml-3",
    "pr-6",
    "-ms-px",
    "left-0",
    "right-2",
    "text-left",
    "rounded-l-lg",
    "rounded-t-lg",
    "border-l",
    "border-s",
    "space-x-2",
    "divide-x",
    "dark:bg-gray-900",
    "dark:text-gray-100",
    "md:grid-cols-3",
    "sm:col-span-2",
    "lg:pr-0",
    "hover:bg-gray-50/80",
    "group-hover:opacity-100",
    "focus-visible:ring-2",
    "group-focus-visible/inert:ring-2",
    "[@container(min-width:44rem)]:grid",
    "[@container(min-width:44rem)]:grid-cols-[minmax(0,1fr)_auto]",
    "[@container(max-width:45rem)]:block",
    "[@container_not_(max-width:45rem)]:hidden",
    "[@media(hover:hover)]:absolute",
    "grid-cols-[repeat(auto-fill,minmax(min(100%,17rem),1fr))]",
    "basis-[4.8em]",
    "!mt-0",
    "max-md:sr-only",
    "motion-safe:animate-pulse",
    "has-[[aria-expanded=true]]:opacity-100",
    "[&>div]:w-full",
    "font-display",
    "h-8",
  ];

  test("says what the runtime said for the same classes, rule for rule and in the same order", async () => {
    await loadPlayCdn({ withReadingDirection: true, config: DASHBOARD_CONFIG });

    try {
      await addClassNames(CLASSES);

      const runtimeCss: string = playCdnCss();
      const builtCss: string = await EsbuildTailwind.compileStylesheet(
        DASHBOARD_CONFIG,
        new Set<string>(CLASSES),
      );

      // Left and right follow the reading direction; dark mode is the class's.
      for (const written of [
        ".ml-3{margin-inline-start:0.75rem}",
        ".pr-6{padding-inline-end:1.5rem}",
        ".dark\\:bg-gray-900:is(.dark *){",
        "@container (min-width:44rem){",
        ".basis-\\[4\\.8em\\]{flex-basis:4.8em}",
        "/*! tailwindcss v3.4.5 | MIT License | https://tailwindcss.com*/",
      ]) {
        expect(builtCss).toContain(written);
      }

      const runtime: CssShape = cssShapeOf(runtimeCss);
      const built: CssShape = cssShapeOf(builtCss);

      expect(runtime.atoms.size).toBeGreaterThan(100);
      expect(
        Array.from(runtime.atoms).filter((atom: string): boolean => {
          return !built.atoms.has(atom);
        }),
      ).toEqual([]);
      expect(
        Array.from(built.atoms).filter((atom: string): boolean => {
          return !runtime.atoms.has(atom);
        }),
      ).toEqual([]);
      expect(rulesOutOfOrder(runtime, built)).toEqual([]);
      expect(rulesOutOfOrder(built, runtime)).toEqual([]);

      /*
       * The utilities - every rule after the base layer - are written alike
       * but for a space: "0px !important" and "@container(" in the
       * runtime's, "0px!important" and "@container (" in the build's.
       */
      const utilitiesOf: (css: string) => string = (css: string): string => {
        return css
          .slice(css.indexOf(".isolation-auto{"))
          .replace(/ !important/g, "!important")
          .replace(/@(container|media)\(/g, "@$1 (");
      };

      expect(utilitiesOf(builtCss)).toBe(utilitiesOf(runtimeCss));
    } finally {
      unloadPlayCdn();
    }
  }, 120000);
});

describe("writing the stylesheet", () => {
  test("writes the one file the server finds, by its content's hash, and takes away the last build's", () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");

    const first: WrittenStylesheet = EsbuildTailwind.writeStylesheet(
      outdir,
      ".a{color:red}",
    );

    expect(first.fileName).toBe(
      EsbuildTailwind.getStylesheetFileName(".a{color:red}"),
    );
    expect(fs.readFileSync(first.filePath, "utf8")).toBe(".a{color:red}");

    // What the bundle wrote beside it is left alone.
    writeFile(path.join(outdir, "Index-ABCDEFGH.js"), "");
    writeFile(path.join(outdir, "tailwind-not-ours.css"), "");

    const second: WrittenStylesheet = EsbuildTailwind.writeStylesheet(
      outdir,
      ".a{color:blue}",
    );

    expect(fs.readdirSync(outdir).sort()).toEqual(
      ["Index-ABCDEFGH.js", second.fileName, "tailwind-not-ours.css"].sort(),
    );

    // The same content again: the same file, kept as it was.
    const modifiedAt: number = fs.statSync(second.filePath).mtimeMs;
    const third: WrittenStylesheet = EsbuildTailwind.writeStylesheet(
      outdir,
      ".a{color:blue}",
    );

    expect(third).toEqual(second);
    expect(fs.statSync(third.filePath).mtimeMs).toBe(modifiedAt);
    expect(
      fs.readdirSync(outdir).filter((name: string): boolean => {
        return name.endsWith(".tmp");
      }),
    ).toEqual([]);
  });
});

describe("a bundle's stylesheet, end to end", () => {
  const makeProject: () => {
    root: string;
    metafile: Metafile;
    views: string;
    outdir: string;
    component: string;
  } = (): {
    root: string;
    metafile: Metafile;
    views: string;
    outdir: string;
    component: string;
  } => {
    const root: string = makeTemporaryDirectory();
    const component: string = writeFile(
      path.join(root, "src", "Component.tsx"),
      [
        'export const A = () => <div className="ml-3 dark:bg-gray-900" />;',
        "// tailwind-runtime-classes: md:grid-cols-{1..2}",
      ].join("\n"),
    );

    writeFile(path.join(root, "src", "en.json"), '{"a": "bg-red-500"}');
    writeFile(
      path.join(root, "views", "index.ejs"),
      '<body class="h-full bg-gray-50"></body>',
    );

    return {
      root,
      component,
      views: path.join(root, "views"),
      outdir: path.join(root, "public", "dist"),
      metafile: {
        inputs: {
          "src/Component.tsx": {},
          "src/en.json": {},
          "locales:en": {},
        },
      },
    };
  };

  test("is compiled from the bundle's files, its views and its declarations, and written beside the bundle", async () => {
    const project: ReturnType<typeof makeProject> = makeProject();

    const built: BuiltStylesheet =
      await EsbuildTailwind.buildTailwindStylesheet({
        metafile: project.metafile,
        workingDirectory: project.root,
        outdir: project.outdir,
        tailwind: { config: DASHBOARD_CONFIG, views: [project.views] },
      });

    const css: string = fs.readFileSync(built.filePath, "utf8");

    expect(path.dirname(built.filePath)).toBe(project.outdir);
    expect(built.fileName).toBe(EsbuildTailwind.getStylesheetFileName(css));
    expect(css).toContain(".ml-3{margin-inline-start:0.75rem}");
    expect(css).toContain("dark\\:bg-gray-900:is(.dark *)");
    expect(css).toContain(".md\\:grid-cols-2");
    expect(css).toContain(".bg-gray-50");
    // Written compactly, as the runtime wrote it.
    expect(css).not.toContain("\n");
    // From the views: the partials every index.ejs includes are read too.
    expect(built.files).toBeGreaterThan(2);
    // A translation's class is drawn by the code that renders it, never read from JSON.
    expect(css).not.toContain(".bg-red-500");
    expect(built.bytes).toBe(Buffer.byteLength(css));
    expect(built.gzipBytes).toBeGreaterThan(0);
    expect(built.gzipBytes).toBeLessThan(built.bytes);
    expect(built.describe()).toMatch(
      /^tailwind-[0-9A-F]{12}\.css: \d+\.\d KiB, \d+\.\d KiB gzipped, from \d+ files in \d+\.\d s$/,
    );
  }, 120000);

  test("watch writes it after each build, again only when a file changed, and skips a build that failed", async () => {
    const project: ReturnType<typeof makeProject> = makeProject();
    const callbacks: Array<
      (result: {
        errors: Array<unknown>;
        metafile?: Metafile | undefined;
      }) => Promise<void> | void
    > = [];

    const plugin: EsbuildPlugin = EsbuildTailwind.createTailwindWatchPlugin({
      serviceName: "Test",
      workingDirectory: project.root,
      outdir: project.outdir,
      tailwind: { config: DASHBOARD_CONFIG, views: [project.views] },
    });

    plugin.setup({
      onEnd: (
        callback: (result: {
          errors: Array<unknown>;
          metafile?: Metafile | undefined;
        }) => Promise<void> | void,
      ): void => {
        callbacks.push(callback);
      },
    });

    expect(plugin.name).toBe("oneuptime-tailwind-stylesheet");
    expect(callbacks).toHaveLength(1);

    const log: ReturnType<typeof jest.spyOn> = jest
      .spyOn(console, "log")
      .mockImplementation(() => {});

    try {
      const onEnd: (result: {
        errors: Array<unknown>;
        metafile?: Metafile | undefined;
      }) => Promise<void> | void = callbacks[0]!;

      await onEnd({ errors: [], metafile: project.metafile });

      const listStylesheets: () => Array<string> = (): Array<string> => {
        return fs
          .readdirSync(project.outdir)
          .filter((name: string): boolean => {
            return EsbuildTailwind.STYLESHEET_FILE_PATTERN.test(name);
          });
      };

      const first: Array<string> = listStylesheets();

      expect(first).toHaveLength(1);
      expect(log).toHaveBeenCalledTimes(1);

      // Nothing changed: nothing compiled.
      await onEnd({ errors: [], metafile: project.metafile });
      expect(log).toHaveBeenCalledTimes(1);

      // A failed build is not compiled.
      await onEnd({ errors: [{ text: "failed" }], metafile: project.metafile });
      expect(log).toHaveBeenCalledTimes(1);

      // A save that adds a class: a new stylesheet, with it, in place of the last.
      fs.appendFileSync(
        project.component,
        '\nexport const B = () => <div className="pt-9" />;\n',
      );
      const future: Date = new Date(Date.now() + 5000);
      fs.utimesSync(project.component, future, future);

      await onEnd({ errors: [], metafile: project.metafile });

      const second: Array<string> = listStylesheets();

      expect(log).toHaveBeenCalledTimes(2);
      expect(second).toHaveLength(1);
      expect(second[0]).not.toBe(first[0]);

      const css: string = fs.readFileSync(
        path.join(project.outdir, second[0]!),
        "utf8",
      );

      expect(css).toContain(".pt-9{");
      // What was read before is kept.
      expect(css).toContain(".ml-3");
    } finally {
      log.mockRestore();
    }
  }, 120000);
});
