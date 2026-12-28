import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import {
  MERMAID_BROWSER_BUILD_DIRECTORY,
  MERMAID_BROWSER_ENTRY,
  buildMermaidBrowserBundle,
} from "../../UI/esbuild-mermaid";

/*
 * THE JAVASCRIPT THE FRONTENDS' BUNDLES ARE WRITTEN IN (#12418).
 *
 * Common/UI/esbuild-config.js built for ES2017, so esbuild rewrote every
 * optional chain and ?? into temporaries and conditionals, every object
 * spread and rest into calls of its __spreadValues, __spreadProps and
 * __objRest helpers, and every async generator and for await into a state
 * machine, across every chunk of every frontend. Every browser
 * the product supports runs ES2020 as it is written: the docs promise the
 * installable app on iOS 16.4 or later, Safari on macOS Sonoma 14 or
 * later, and Edge or Chrome, and every first load already builds regular
 * expressions with a lookbehind as it starts, which Safari runs from 16.4.
 *
 * Built here with the real createConfig, in production mode, as each
 * frontend builds: in a child process, where NODE_ENV decides the mode as it
 * loads.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const ESBUILD_CONFIG: string = path.join(COMMON, "UI", "esbuild-config.js");

let fixture: string = "";

beforeAll(() => {
  fixture = fs.mkdtempSync(path.join(os.tmpdir(), "esbuild-target-"));
  fs.writeFileSync(
    path.join(fixture, "Entry.js"),
    [
      "export function merged(base, extra) {",
      "  return { ...base, extra, total: base?.count ?? 0 };",
      "}",
      "export function rest({ id, ...others }) {",
      "  return [id, others];",
      "}",
      "export async function* pages(read) {",
      "  for await (const page of read()) {",
      "    yield page;",
      "  }",
      "}",
      "export function parse(text) {",
      "  try {",
      "    return JSON.parse(text);",
      "  } catch {",
      "    return null;",
      "  }",
      "}",
      "export const AFTER_A_LETTER = /(?<=\\p{L})\\d+/u;",
      "export const NAMED = /(?<year>\\d{4})-(?<month>\\d{2})/;",
      "",
    ].join("\n"),
  );

  /*
   * A model as Common writes one: a field its decorator gives an accessor,
   * compiled with Common's own tsconfig.
   */
  fs.mkdirSync(path.join(fixture, "Models"));
  fs.writeFileSync(
    path.join(fixture, "Models", "tsconfig.json"),
    JSON.stringify({ extends: path.join(COMMON, "tsconfig.json") }),
  );
  fs.writeFileSync(
    path.join(fixture, "Models", "Model.ts"),
    [
      "function Column(): PropertyDecorator {",
      "  return (target: object, key: string | symbol): void => {",
      "    Object.defineProperty(target, key, {",
      "      get(this: Model): unknown {",
      "        return this.values[String(key)];",
      "      },",
      "      set(this: Model, value: unknown): void {",
      "        this.values[String(key)] = value;",
      "      },",
      "      configurable: true,",
      "    });",
      "  };",
      "}",
      "",
      "export class Model {",
      "  public values: Record<string, unknown> = {};",
      "",
      "  @Column()",
      '  public name?: string = "unnamed";',
      "",
      "  @Column()",
      "  public slug?: string;",
      "}",
      "",
    ].join("\n"),
  );
});

afterAll(() => {
  fs.rmSync(fixture, { recursive: true, force: true });
});

interface Built {
  target: unknown;
  text: string;
  // What the built module did, where the build was run.
  ran?: unknown;
}

/*
 * Builds one entry of the fixture as a frontend's production build does,
 * and, given a script, runs it against the built module (as `built`).
 */
const build: (entry: string, run?: string) => Built = (
  entry: string,
  run?: string,
): Built => {
  const script: string = `
    const path = require("path");
    const configModule = require(${JSON.stringify(ESBUILD_CONFIG)});
    const esbuild = require(require.resolve("esbuild", {
      paths: [path.dirname(${JSON.stringify(ESBUILD_CONFIG)})],
    }));
    const outdir = path.join(${JSON.stringify(fixture)}, "out");
    const config = configModule.createConfig({ serviceName: "Dashboard" });

    config.entryPoints = [path.join(${JSON.stringify(fixture)}, ${JSON.stringify(entry)})];
    config.outdir = outdir;
    config.write = false;
    config.splitting = false;
    config.logLevel = "silent";

    esbuild.build(config).then(async (result) => {
      const text = result.outputFiles.find((file) => {
        return file.path.endsWith(".js");
      }).text;
      let ran;

      ${
        run
          ? `const built = await import(
              "data:text/javascript;base64," + Buffer.from(text).toString("base64")
            );
            ran = (${run})(built);`
          : ""
      }
      console.log(JSON.stringify({ target: config.target, text, ran }));
    }).catch((error) => {
      console.error(error);
      process.exitCode = 1;
    });
  `;

  return JSON.parse(
    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: COMMON,
      env: { ...process.env, NODE_ENV: "production" },
      encoding: "utf8",
      timeout: 120000,
    }),
  ) as Built;
};

describe("a frontend's production bundle", () => {
  let built: Built;

  beforeAll(() => {
    built = build("Entry.js");
  });

  test("is built for ES2020", () => {
    expect(built.target).toBe("es2020");
  });

  test("keeps optional chaining, ?? and object spread and rest as written", () => {
    expect(built.text).toContain("?.count");
    expect(built.text).toContain("??0");
    expect(built.text).toMatch(/\{\.\.\.\w+,/);
    expect(built.text).toMatch(/\{id:\w+,\.\.\.\w+\}/);
  });

  test("keeps a catch without a binding, and an async generator, as written", () => {
    expect(built.text).toMatch(/catch\{/);
    expect(built.text).toMatch(/async function\*/);
    expect(built.text).toMatch(/for await\(/);
  });

  test("has none of the helpers esbuild lowers them with", () => {
    /*
     * Minified, the helpers lose their names (__spreadValues, __spreadProps,
     * __objRest, __asyncGenerator, __forAwait), so what they call is looked
     * for instead: none of it is the fixture's own.
     */
    for (const call of [
      // __spreadValues and __objRest copy symbols too.
      "getOwnPropertySymbols",
      "propertyIsEnumerable",
      // __spreadProps.
      "getOwnPropertyDescriptors",
      // __asyncGenerator and __forAwait.
      "asyncIterator",
    ]) {
      expect([call, built.text.includes(call)]).toEqual([call, false]);
    }
  });

  test("keeps a regular expression's lookbehind and named groups as the literal it is", () => {
    expect(built.text).toContain("/(?<=\\p{L})\\d+/u");
    expect(built.text).toContain("/(?<year>\\d{4})-(?<month>\\d{2})/");
    expect(built.text).not.toContain("new RegExp");
  });
});

describe("a model in a frontend's production bundle", () => {
  /*
   * A class field is ES2022's: ES2020 does not change how one is compiled.
   * Common's tsconfig, as esbuild reads it, still says a field is set by
   * assignment, so a decorated field goes through its decorator's accessor,
   * as every model's columns do. Defined instead, an instance's own field
   * would hide the accessor, and a value set on it would never reach the
   * model's data.
   */
  test("sets its decorated fields through their accessors, as Common's tsconfig says", () => {
    const built: Built = build(
      "Models/Model.ts",
      `(built) => {
        const model = new built.Model();
        model.slug = "checkout";

        return {
          values: model.values,
          ownKeys: Object.keys(model),
        };
      }`,
    );

    expect(built.ran).toEqual({
      // The initializer, assigned through the accessor; then the slug.
      values: { name: "unnamed", slug: "checkout" },
      ownKeys: ["values"],
    });
  });
});

describe("the docs' and the blog's mermaid", () => {
  // Built as the frontends' production bundles are (UI/esbuild-mermaid.js).
  test("is built for ES2020 too", async () => {
    const calls: Array<Record<string, unknown>> = [];

    await buildMermaidBrowserBundle({
      build: async (options: Record<string, unknown>): Promise<unknown> => {
        calls.push(options);

        return {
          outputFiles: [
            {
              path: path.join(
                MERMAID_BROWSER_BUILD_DIRECTORY,
                MERMAID_BROWSER_ENTRY,
              ),
              text: "",
            },
          ],
          metafile: { inputs: {} },
        };
      },
    });

    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      target: "es2020",
      minify: true,
      keepNames: true,
    });
  });
});
