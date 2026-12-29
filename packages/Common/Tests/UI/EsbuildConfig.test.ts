import { afterAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * createConfig() is what every frontend bundle is built from. Two of its fields
 * decide how many bytes every user downloads on a cold load and how much the
 * image carries: `minify` and `sourcemap`. Both are derived from NODE_ENV, and
 * getting the derivation backwards fails silently - the build succeeds either
 * way, and the only symptom is a multi-megabyte bundle in production or an
 * undebuggable one in development.
 *
 * These run createConfig for real, in a node subprocess, the same way the build
 * loads it. Requiring esbuild-config.js pulls in esbuild, which refuses to load
 * under the jsdom-based environment Common's jest config uses (jsdom's
 * TextEncoder does not produce a real Uint8Array and esbuild asserts on that),
 * and a `@jest-environment node` docblock does not help because Common's shared
 * jest.setup.ts touches `window`. Spawning node is also exactly how the build
 * itself loads this module - see Tests/Server/Utils/TailwindBuildCopy.test.ts,
 * which does the same for the Tailwind copy.
 */

const ESBUILD_CONFIG: string = path.resolve(
  __dirname,
  "..",
  "..",
  "UI",
  "esbuild-config.js",
);

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const temporaryRoots: Array<string> = [];

/*
 * The five services that go through createConfig. BrowserRecorder is
 * deliberately absent: it has its own esbuild.config.js and never calls
 * createConfig.
 */
const FRONTENDS: Array<[string, string]> = [
  ["Accounts", "/accounts/dist/"],
  ["Dashboard", "/dashboard/dist/"],
  ["AdminDashboard", "/admin/dist/"],
  ["StatusPage", "/status-page/dist/"],
  ["PublicDashboard", "/public-dashboard/dist/"],
];

const APP_FEATURE_SETS: string = path.join(
  REPOSITORY_ROOT,
  "packages",
  "App",
  "FeatureSet",
);

// A page that declares UTF-8.
const UTF8_PAGE: RegExp = /<meta charset="utf-8"\s*\/?>/i;

// A letter written as an escape: \xNN, \uNNNN or \u{N...}.
const ESCAPED_LETTER: RegExp =
  /\\(x[0-9A-Fa-f]{2}|u[0-9A-Fa-f]{4}|u\{[0-9A-Fa-f]+\})/;

// Words in German, Persian, Japanese and Russian, and an arrow.
const WORDS_OUTSIDE_ASCII: string = "Schließen ذخیره 保存 Сохранить →";

interface ConfigSnapshot {
  entryPoints: Array<string>;
  bundle: boolean;
  outdir: string;
  format: string;
  platform: string;
  target: string;
  sourcemap: string | boolean;
  minify: boolean;
  /*
   * Optional on purpose: when createConfig does not set keepNames at all,
   * JSON.stringify drops the key entirely and it arrives here as undefined,
   * not false. Typing it `boolean` would let a `toBe(true)` assertion read as
   * though the field is always present when it is not.
   */
  keepNames?: boolean;
  // Optional for the same reason: a config that sets none arrives as undefined.
  charset?: string;
  treeShaking: boolean;
  splitting: boolean;
  publicPath: string;
  metafile: boolean;
  external: Array<string>;
  loader: Record<string, string>;
  resolveExtensions: Array<string>;
  defineKeys: Array<string>;
  definedNodeEnv: string;
  keys: Array<string>;
  pluginNames: Array<string>;
}

type ChildEnvironment = Record<string, string>;

/*
 * jest runs with NODE_ENV=test, so "unset" has to mean actually deleting it
 * from the child's environment rather than inheriting whatever is here.
 */
function childEnvironment(nodeEnv: string | null): ChildEnvironment {
  const environment: ChildEnvironment = {};

  for (const key of Object.keys(process.env)) {
    const value: string | undefined = process.env[key];

    if (typeof value === "string") {
      environment[key] = value;
    }
  }

  delete environment["NODE_ENV"];
  delete environment["analyze"];

  if (nodeEnv !== null) {
    environment["NODE_ENV"] = nodeEnv;
  }

  return environment;
}

function runNode(script: string, nodeEnv: string | null): string {
  return childProcess
    .execFileSync(process.execPath, ["-e", script], {
      cwd: REPOSITORY_ROOT,
      encoding: "utf8",
      env: childEnvironment(nodeEnv),
    })
    .trim();
}

/*
 * The real config object holds plugin closures and so is not JSON-serializable
 * in full. Snapshot every field a build actually depends on, plus the raw key
 * list, so a dropped or renamed field is caught even if no assertion below
 * names it.
 */
function readConfig(
  nodeEnv: string | null,
  publicPath: string = "/dashboard/dist/",
  serviceName: string = "Dashboard",
): ConfigSnapshot {
  const script: string = `
    const c = require(${JSON.stringify(ESBUILD_CONFIG)});
    const cfg = c.createConfig({
      serviceName: ${JSON.stringify(serviceName)},
      publicPath: ${JSON.stringify(publicPath)},
    });
    console.log(JSON.stringify({
      entryPoints: cfg.entryPoints,
      bundle: cfg.bundle,
      outdir: cfg.outdir,
      format: cfg.format,
      platform: cfg.platform,
      target: cfg.target,
      sourcemap: cfg.sourcemap,
      minify: cfg.minify,
      keepNames: cfg.keepNames,
      charset: cfg.charset,
      treeShaking: cfg.treeShaking,
      splitting: cfg.splitting,
      publicPath: cfg.publicPath,
      metafile: cfg.metafile,
      external: cfg.external,
      loader: cfg.loader,
      resolveExtensions: cfg.resolveExtensions,
      defineKeys: Object.keys(cfg.define),
      definedNodeEnv: JSON.parse(cfg.define["process.env.NODE_ENV"]),
      keys: Object.keys(cfg),
      pluginNames: cfg.plugins.map(function (p) { return p.name; }),
    }));
  `;

  return JSON.parse(runNode(script, nodeEnv)) as ConfigSnapshot;
}

function makeTempDir(prefix: string): string {
  const root: string = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temporaryRoots.push(root);
  return root;
}

describe("the frontend build config's production output settings", () => {
  afterAll(() => {
    while (temporaryRoots.length > 0) {
      fs.rmSync(temporaryRoots.pop() as string, {
        recursive: true,
        force: true,
      });
    }
  });

  describe("minification", () => {
    test("is on for a production build", () => {
      /*
       * The happy path, and the whole point: `npm run build-frontends:prod`
       * runs with NODE_ENV=production and must emit minified bundles. One
       * service measured 4,842,357 bytes unminified against 2,636,716
       * minified.
       */
      const config: ConfigSnapshot = readConfig("production");

      expect(config.minify).toBe(true);
    });

    test("is off when NODE_ENV is not set at all", () => {
      /*
       * The plain `npm run build-frontends` / watch path. Minifying here would
       * slow every watch rebuild and make every browser stack trace useless,
       * for a size win nobody is measuring on a laptop.
       */
      const config: ConfigSnapshot = readConfig(null);

      expect(config.minify).toBe(false);
    });

    test("is off for an explicit development build", () => {
      const config: ConfigSnapshot = readConfig("development");

      expect(config.minify).toBe(false);
    });

    test("is off for any NODE_ENV that is not exactly production", () => {
      /*
       * isDev is `NODE_ENV !== "production"`, so anything else - including the
       * "test" jest itself sets, and a capitalised "Production" typo in a CI
       * variable - has to land on the development side rather than silently
       * half-enabling a production build.
       */
      for (const nodeEnv of ["test", "staging", "Production", "PRODUCTION"]) {
        expect([nodeEnv, readConfig(nodeEnv).minify]).toEqual([nodeEnv, false]);
      }
    });

    test("agrees with the NODE_ENV baked into the bundle", () => {
      /*
       * Both come off the same isDev, so they can never disagree - but a
       * bundle that defines process.env.NODE_ENV as "production" (stripping
       * React's dev warnings) while shipping unminified is exactly the
       * half-configured state this guards.
       */
      expect(readConfig("production").definedNodeEnv).toBe("production");
      expect(readConfig("production").minify).toBe(true);

      expect(readConfig(null).definedNodeEnv).toBe("development");
      expect(readConfig(null).minify).toBe(false);
    });

    test("is enabled for every one of the five frontends", () => {
      /*
       * All five go through the same createConfig, so this is really a guard
       * against someone adding a per-service opt-out later.
       */
      for (const [serviceName, publicPath] of FRONTENDS) {
        const config: ConfigSnapshot = readConfig(
          "production",
          publicPath,
          serviceName,
        );

        expect([serviceName, config.minify]).toEqual([serviceName, true]);
      }
    });
  });

  describe("keepNames", () => {
    test("is on so minification cannot rename functions or classes", () => {
      /*
       * esbuild renames functions and classes when minifying. Anything reading
       * fn.name or instance.constructor.name at runtime - error classes that
       * switch on their own name, displayName inference - breaks only in
       * production, only after a deploy.
       */
      expect(readConfig("production").keepNames).toBe(true);
    });

    test("is on in development too, so both modes behave identically", () => {
      /*
       * If keepNames were gated on production, a name-dependent bug would
       * behave differently in dev than in the image - which is the situation
       * keepNames exists to prevent.
       */
      expect(readConfig(null).keepNames).toBe(true);
      expect(readConfig("development").keepNames).toBe(true);
    });
  });

  /*
   * #8650: written as ASCII, every letter outside it became a \u escape,
   * six bytes for a Persian letter UTF-8 writes in two: the Dashboard's
   * Persian, Arabic, Russian and Hindi locale chunks were twice the size of
   * the words they carry. Every frontend loads its build as module scripts,
   * which a browser always reads as UTF-8.
   */
  describe("charset", () => {
    test("writes UTF-8 in production and in development, for every frontend", () => {
      for (const nodeEnv of ["production", null, "development"]) {
        for (const [serviceName, publicPath] of FRONTENDS) {
          expect([
            nodeEnv,
            serviceName,
            readConfig(nodeEnv, publicPath, serviceName).charset,
          ]).toEqual([nodeEnv, serviceName, "utf8"]);
        }
      }
    });

    test("every frontend loads what it builds as a module script, from a page that declares UTF-8", () => {
      for (const [serviceName] of FRONTENDS) {
        const view: string = fs.readFileSync(
          path.join(APP_FEATURE_SETS, serviceName, "views", "index.ejs"),
          "utf8",
        );

        // The page reads as UTF-8.
        expect([serviceName, UTF8_PAGE.test(view)]).toEqual([
          serviceName,
          true,
        ]);

        // Its entry is a module, which a browser reads as UTF-8 whatever the server says.
        const entryTags: Array<string> = (
          view.match(/<script[^>]*src="[^"]*\/dist\/[^"]*"[^>]*>/g) || []
        ).filter((tag: string): boolean => {
          return !tag.includes("/assets/");
        });

        expect([serviceName, entryTags.length > 0]).toEqual([
          serviceName,
          true,
        ]);

        for (const tag of entryTags) {
          expect([serviceName, tag, tag.includes('type="module"')]).toEqual([
            serviceName,
            tag,
            true,
          ]);
        }
      }
    });
  });

  describe("sourcemaps (unchanged behaviour)", () => {
    test("stay inline in development", () => {
      expect(readConfig(null).sourcemap).toBe("inline");
      expect(readConfig("development").sourcemap).toBe("inline");
    });

    test("stay off in production", () => {
      /*
       * Turning minification on is not licence to start emitting sourcemaps:
       * that would put the readable sources back into the image and undo most
       * of the size win.
       */
      expect(readConfig("production").sourcemap).toBe(false);
    });
  });

  describe("everything else the build depends on", () => {
    test("keeps the exact same set of config fields in both modes", () => {
      /*
       * esbuild ignores nothing quietly, but a field dropped while editing
       * this file - splitting, publicPath, resolveExtensions - produces a
       * build that still succeeds and a frontend that does not load. The key
       * list is the tripwire.
       */
      const expectedKeys: Array<string> = [
        "entryPoints",
        "bundle",
        "outdir",
        "format",
        "platform",
        "target",
        "sourcemap",
        "minify",
        "keepNames",
        "charset",
        "treeShaking",
        "splitting",
        "publicPath",
        // Where a production build writes an imported image (#12421).
        "assetNames",
        "define",
        "external",
        "alias",
        "inject",
        "plugins",
        "loader",
        "resolveExtensions",
        "metafile",
      ];

      expect(readConfig("production").keys.sort()).toEqual(
        [...expectedKeys].sort(),
      );
      expect(readConfig(null).keys.sort()).toEqual([...expectedKeys].sort());
    });

    test("keeps format, target, platform, splitting and tree shaking", () => {
      for (const nodeEnv of ["production", null]) {
        const config: ConfigSnapshot = readConfig(nodeEnv);

        expect([
          nodeEnv,
          config.format,
          config.platform,
          config.target,
          config.splitting,
          config.treeShaking,
          config.bundle,
        ]).toEqual([nodeEnv, "esm", "browser", "es2020", true, true, true]);
      }
    });

    test("keeps the entry point, outdir and publicPath each service relies on", () => {
      const config: ConfigSnapshot = readConfig(
        "production",
        "/status-page/dist/",
        "StatusPage",
      );

      expect(config.entryPoints).toEqual(["./src/Index.tsx"]);
      expect(config.outdir).toBe("./public/dist");
      expect(config.publicPath).toBe("/status-page/dist/");
    });

    test("keeps the loaders, resolveExtensions and externals", () => {
      const config: ConfigSnapshot = readConfig("production");

      expect(config.loader).toEqual({
        ".tsx": "tsx",
        ".ts": "ts",
        ".jsx": "jsx",
        ".js": "js",
        ".json": "json",
      });
      expect(config.resolveExtensions).toEqual([
        ".tsx",
        ".ts",
        ".jsx",
        ".js",
        ".json",
        ".css",
        ".scss",
      ]);
      expect(config.external).toEqual(["react-native-sqlite-storage"]);
    });

    test("keeps all eight plugins wired, in order", () => {
      /*
       * Minified output still has to go through the mermaid guard, the
       * refractor shim, the time zone data, the browser's buffer, the
       * single-copy resolver, the CSS/asset loaders and the private key
       * text. None of them fails loudly when dropped: without the guard a
       * prebuilt mermaid bundle, with its own copies of mermaid's
       * dependencies, can come back unnoticed, without the time zone data
       * every page loads moment-timezone's whole history again (issue
       * #12417), without the buffer's plugin every page loads the buffer
       * package whether it uses it or not, without the resolver a public
       * dashboard bundles recharts twice again (issue #9335), without the
       * CSS loader the page is silently unstyled, and without the private
       * key text a company's security gateway cuts names out of a script
       * again (issue #21995). The time zone data comes before the resolver,
       * which would otherwise answer a frontend's own import of
       * moment-timezone first.
       */
      for (const nodeEnv of ["production", null]) {
        expect([nodeEnv, readConfig(nodeEnv).pluginNames]).toEqual([
          nodeEnv,
          [
            "mermaid-from-source",
            "refractor-compatibility",
            "oneuptime-timezone-data",
            "oneuptime-buffer-in-browser",
            "single-copy-packages",
            "css",
            "file-loader",
            "oneuptime-private-key-text",
          ],
        ]);
      }
    });

    test("runs a frontend's additionalPlugins after the shared eight, without new config keys", () => {
      // The Dashboard passes its runtime-locales plugin this way.
      const output: string = runNode(
        `
        const c = require(${JSON.stringify(ESBUILD_CONFIG)});
        const cfg = c.createConfig({
          serviceName: "Dashboard",
          publicPath: "/dashboard/dist/",
          additionalPlugins: [
            { name: "first-extra", setup: function () {} },
            { name: "second-extra", setup: function () {} },
          ],
        });
        console.log(JSON.stringify({
          pluginNames: cfg.plugins.map(function (p) { return p.name; }),
          keys: Object.keys(cfg).sort(),
        }));
        `,
        "production",
      );
      const withExtras: { pluginNames: Array<string>; keys: Array<string> } =
        JSON.parse(output) as {
          pluginNames: Array<string>;
          keys: Array<string>;
        };

      expect(withExtras.pluginNames).toEqual([
        "mermaid-from-source",
        "refractor-compatibility",
        "oneuptime-timezone-data",
        "oneuptime-buffer-in-browser",
        "single-copy-packages",
        "css",
        "file-loader",
        "oneuptime-private-key-text",
        "first-extra",
        "second-extra",
      ]);
      expect(withExtras.keys).toEqual(
        [...readConfig("production").keys].sort(),
      );
    });

    test("leaves the metafile gated on the analyze flag, not on NODE_ENV", () => {
      expect(readConfig("production").metafile).toBe(false);
      expect(readConfig(null).metafile).toBe(false);
    });
  });

  describe("the code editor needs no runtime of its own", () => {
    /*
     * The code editor used to be Monaco: a runtime copied next to every
     * bundle at build time and found at run time through a
     * MONACO_ASSET_PATH the build defined. The editor is now ordinary code in
     * the bundle, so neither the define nor the copy may come back.
     */
    test("defines NODE_ENV and nothing else, for every frontend", () => {
      for (const [serviceName, publicPath] of FRONTENDS) {
        for (const nodeEnv of ["production", null]) {
          const config: ConfigSnapshot = readConfig(
            nodeEnv,
            publicPath,
            serviceName,
          );

          expect([serviceName, nodeEnv, config.defineKeys]).toEqual([
            serviceName,
            nodeEnv,
            ["process.env.NODE_ENV"],
          ]);
        }
      }
    });

    interface AssetRun {
      ok: boolean;
      error: string;
      assets: Array<string>;
    }

    /*
     * The module's own build() and watch(), not esbuild directly: they are
     * what copied Monaco next to the bundle, and what still copies Tailwind.
     */
    function runAssetStep(step: "build" | "watch"): AssetRun {
      const root: string = makeTempDir("oneuptime-esbuild-assets-");
      const entry: string = path.join(root, "src", "Index.js");
      const outdir: string = path.join(root, "public", "dist");
      const assetsDirectory: string = path.join(root, "public", "assets");

      fs.mkdirSync(path.dirname(entry), { recursive: true });
      fs.writeFileSync(entry, "export const answer = 42;\n");

      const script: string = `
        const c = require(${JSON.stringify(ESBUILD_CONFIG)});
        const fs = require("fs");
        const path = require("path");

        const cfg = c.createConfig({
          serviceName: "Dashboard",
          publicPath: "/dashboard/dist/",
        });

        cfg.entryPoints = [${JSON.stringify(entry)}];
        cfg.outdir = ${JSON.stringify(outdir)};

        function list(directory, prefix) {
          if (!fs.existsSync(directory)) {
            return [];
          }

          return fs.readdirSync(directory, { withFileTypes: true }).flatMap(
            function (item) {
              const relative = prefix + item.name;

              return item.isDirectory()
                ? [relative + "/"].concat(
                    list(path.join(directory, item.name), relative + "/"),
                  )
                : [relative];
            },
          );
        }

        // build() and watch() log progress on stdout: mark the result line.
        function report(ok, error) {
          console.log("RESULT " + JSON.stringify({
            ok: ok,
            error: error,
            assets: list(${JSON.stringify(assetsDirectory)}, ""),
          }));
          // watch() keeps esbuild watching; the result is all that is wanted.
          process.exit(0);
        }

        c.${step}(cfg, "Dashboard").then(function () {
          report(true, "");
        }).catch(function (error) {
          report(false, String((error && error.message) || error));
        });
      `;

      const line: string | undefined = runNode(script, "production")
        .split("\n")
        .find((candidate: string): boolean => {
          return candidate.startsWith("RESULT ");
        });

      return JSON.parse((line || "").slice("RESULT ".length)) as AssetRun;
    }

    test.each(["build", "watch"] as Array<"build" | "watch">)(
      "a real %s copies Tailwind next to the bundle, and no Monaco runtime",
      (step: "build" | "watch") => {
        const run: AssetRun = runAssetStep(step);

        expect([run.ok, run.error]).toEqual([true, ""]);

        // The asset step ran, so the absence below is not vacuous.
        expect(run.assets).toContain("js/tailwind-3.4.5.js");

        expect(
          run.assets.filter((asset: string): boolean => {
            return asset.toLowerCase().includes("monaco");
          }),
        ).toEqual([]);
      },
    );
  });

  describe("esbuild actually honours the produced config", () => {
    /*
     * Everything above asserts on the config object. This runs esbuild with
     * it, so an option esbuild rejects (or silently ignores) cannot pass.
     */
    interface BuildResult {
      ok: boolean;
      error: string;
      output: string;
    }

    function buildFixture(nodeEnv: string | null): BuildResult {
      const root: string = makeTempDir("oneuptime-esbuild-config-");
      const entry: string = path.join(root, "Entry.js");
      const outdir: string = path.join(root, "out");

      fs.writeFileSync(
        entry,
        `
        export class MyDistinctiveClassName {
          constructor(theFirstArgument, theSecondArgument) {
            this.total = theFirstArgument + theSecondArgument;
          }
        }

        export function myDistinctiveFunctionName(aLongParameterName) {
          const anUnusedLocalVariableName = aLongParameterName * 2;
          return anUnusedLocalVariableName + 1;
        }

        globalThis.result = new MyDistinctiveClassName(
          1,
          myDistinctiveFunctionName(2),
        );

        // Words in four scripts, as a locale chunk carries them (#8650).
        globalThis.words = "${WORDS_OUTSIDE_ASCII}";
        `,
      );

      const script: string = `
        const c = require(${JSON.stringify(ESBUILD_CONFIG)});
        const fs = require("fs");
        const path = require("path");

        /*
         * esbuild lives in Common/node_modules, so it has to be resolved
         * relative to esbuild-config.js rather than to this script's cwd -
         * which is the repository root, exactly as in the Tailwind copy test.
         */
        const esbuild = require(require.resolve("esbuild", {
          paths: [path.dirname(${JSON.stringify(ESBUILD_CONFIG)})],
        }));

        const cfg = c.createConfig({
          serviceName: "Dashboard",
          publicPath: "/dashboard/dist/",
        });

        cfg.entryPoints = [${JSON.stringify(entry)}];
        cfg.outdir = ${JSON.stringify(outdir)};

        esbuild.build(cfg).then(function () {
          const file = path.join(${JSON.stringify(outdir)}, "Entry.js");
          console.log(JSON.stringify({
            ok: true,
            error: "",
            output: fs.readFileSync(file, "utf8"),
          }));
        }).catch(function (error) {
          console.log(JSON.stringify({
            ok: false,
            error: String((error && error.message) || error),
            output: "",
          }));
        });
      `;

      return JSON.parse(runNode(script, nodeEnv)) as BuildResult;
    }

    test("writes letters outside ASCII as they are, never as escapes, in both modes", () => {
      for (const nodeEnv of ["production", null]) {
        const result: BuildResult = buildFixture(nodeEnv);

        expect([nodeEnv, result.ok, result.error]).toEqual([nodeEnv, true, ""]);
        expect([nodeEnv, result.output.includes(WORDS_OUTSIDE_ASCII)]).toEqual([
          nodeEnv,
          true,
        ]);
        // No \xNN or \uNNNN escape stands in for one of them.
        expect([
          nodeEnv,
          ESCAPED_LETTER.test(withoutInlineSourcemap(result.output)),
        ]).toEqual([nodeEnv, false]);
      }
    });

    test("produces minified output for a production build", () => {
      const result: BuildResult = buildFixture("production");

      expect([result.ok, result.error]).toEqual([true, ""]);

      /*
       * Minified esbuild output collapses to very few lines and drops the
       * source's indentation entirely.
       */
      expect(result.output.split("\n").length).toBeLessThan(5);
      expect(result.output).not.toContain("\n          ");
      expect(result.output).not.toContain("anUnusedLocalVariableName");
    });

    test("keeps class and function names in that minified output", () => {
      /*
       * The keepNames guarantee, proven against the real minifier rather than
       * against the config field.
       */
      const result: BuildResult = buildFixture("production");

      expect(result.output).toContain("MyDistinctiveClassName");
      expect(result.output).toContain("myDistinctiveFunctionName");
    });

    test("produces readable output with an inline sourcemap in development", () => {
      const result: BuildResult = buildFixture(null);

      expect([result.ok, result.error]).toEqual([true, ""]);
      expect(result.output).toContain("anUnusedLocalVariableName");
      expect(result.output).toContain("sourceMappingURL=data:application/json");
    });

    test("emits no sourcemap in the production build", () => {
      const result: BuildResult = buildFixture("production");

      expect(result.output).not.toContain("sourceMappingURL");
    });

    /*
     * The dev bundle carries an inline base64 sourcemap that is several times
     * the size of the code it maps. Comparing raw lengths against it is
     * vacuous - the production bundle comes out smaller whether or not it is
     * minified, so the assertion passes just as happily on a `minify: false`
     * config. Strip the map and compare code against code.
     */
    function withoutInlineSourcemap(output: string): string {
      return output.replace(/\n?\/\/# sourceMappingURL=[^\n]*\n?/g, "");
    }

    test("makes the production bundle at least 20% smaller than the dev code", () => {
      /*
       * The size win is the entire reason for the change, so assert on bytes
       * and not only on the flag.
       */
      const production: BuildResult = buildFixture("production");
      const development: BuildResult = buildFixture(null);

      expect([production.ok, development.ok]).toEqual([true, true]);

      /*
       * Guard the strip: if esbuild ever stopped emitting the inline map, the
       * regex would silently become a no-op and the comparison would change
       * meaning without anything saying so.
       */
      expect(development.output).toContain("sourceMappingURL");

      const developmentCode: string = withoutInlineSourcemap(
        development.output,
      );

      expect(developmentCode).not.toContain("sourceMappingURL");

      const productionBytes: number = production.output.length;
      const developmentBytes: number = developmentCode.length;

      expect([productionBytes > 0, developmentBytes > 0]).toEqual([true, true]);

      /*
       * Measured at 0.35 on this fixture (325 bytes against ~910; the dev
       * output embeds the temp entry's path as a comment, so its exact size
       * moves with the tmpdir) and 0.54 on a real frontend bundle (2,636,716
       * against 4,842,357). Against a `minify: false` config the two outputs
       * are the same code and the ratio measures 1.002, so the budget below is
       * what makes this test load-bearing rather than decorative. 0.8 is
       * deliberately loose: it tracks "minification is on" rather than
       * esbuild's exact codegen, which shifts between versions.
       */
      expect(productionBytes / developmentBytes).toBeLessThanOrEqual(0.8);
    });
  });

  describe("stylesheets go into a production bundle without their comments", () => {
    /*
     * The CSS plugin puts each stylesheet in the bundle as a string, which
     * minifying leaves as written, so every page downloaded every comment of
     * Theme.css (27 KB of them) before it drew (first-load-budgets.js). A
     * production build takes them out itself. These build a stylesheet with
     * createConfig and run the bundle against a stand-in document, reading
     * the text it puts on the page.
     */
    const STYLESHEET: string = [
      "/* About the rule below, for whoever edits it. */",
      ".my-distinctive-rule {",
      "  color: red; /* After a declaration. */",
      '  content: "/* In a string, so not a comment. */";',
      "  background-image: url(/images/a/*b*/c.png);",
      "}",
      "/*! A license, which stays. */",
      ".first/* Between two parts of one selector. */.second {",
      "  color: blue;",
      "}",
      "",
    ].join("\n");

    interface StylesheetBuild {
      ok: boolean;
      error: string;
      stylesheets: Array<string>;
    }

    function buildStylesheet(nodeEnv: string | null): StylesheetBuild {
      const root: string = makeTempDir("oneuptime-esbuild-css-");
      const entry: string = path.join(root, "Entry.js");
      const outdir: string = path.join(root, "out");

      fs.writeFileSync(path.join(root, "Styles.css"), STYLESHEET);
      fs.writeFileSync(entry, 'import "./Styles.css";\n');

      const script: string = `
        const c = require(${JSON.stringify(ESBUILD_CONFIG)});
        const fs = require("fs");
        const path = require("path");
        const vm = require("vm");

        const esbuild = require(require.resolve("esbuild", {
          paths: [path.dirname(${JSON.stringify(ESBUILD_CONFIG)})],
        }));

        const cfg = c.createConfig({
          serviceName: "Dashboard",
          publicPath: "/dashboard/dist/",
        });

        cfg.entryPoints = [${JSON.stringify(entry)}];
        cfg.outdir = ${JSON.stringify(outdir)};

        esbuild.build(cfg).then(function () {
          const stylesheets = [];

          vm.runInNewContext(
            fs.readFileSync(path.join(${JSON.stringify(outdir)}, "Entry.js"), "utf8"),
            {
              document: {
                createElement: function () {
                  return {};
                },
                head: {
                  appendChild: function (style) {
                    stylesheets.push(style.textContent);
                  },
                },
              },
            },
          );

          console.log(JSON.stringify({
            ok: true,
            error: "",
            stylesheets: stylesheets,
          }));
        }).catch(function (error) {
          console.log(JSON.stringify({
            ok: false,
            error: String((error && error.message) || error),
            stylesheets: [],
          }));
        });
      `;

      return JSON.parse(runNode(script, nodeEnv)) as StylesheetBuild;
    }

    test("a production build puts the stylesheet on the page with its comments taken out, and nothing else", () => {
      const result: StylesheetBuild = buildStylesheet("production");

      expect([result.ok, result.error]).toEqual([true, ""]);

      /*
       * The comment alone on its line goes with the line. A comment with
       * nothing but a selector's two parts beside it becomes an empty one,
       * which keeps them two parts (as the comment did); "/*" in a string or
       * an unquoted url( is no comment at all, and a license stays.
       */
      expect(result.stylesheets).toEqual([
        [
          ".my-distinctive-rule {",
          "  color: red; ",
          '  content: "/* In a string, so not a comment. */";',
          "  background-image: url(/images/a/*b*/c.png);",
          "}",
          "/*! A license, which stays. */",
          ".first/**/.second {",
          "  color: blue;",
          "}",
          "",
        ].join("\n"),
      ]);
    });

    test("a development build puts the stylesheet on the page as written", () => {
      const result: StylesheetBuild = buildStylesheet(null);

      expect([result.ok, result.error]).toEqual([true, ""]);
      expect(result.stylesheets).toEqual([STYLESHEET]);
    });

    test("only what the CSS syntax reads as a comment is taken out", () => {
      // Each stylesheet, and what removeCSSComments makes of it.
      const cases: Array<[string, string]> = [
        // A quote a backslash escapes does not end the string.
        [
          '.a::before { content: "\\"/* x */"; }',
          '.a::before { content: "\\"/* x */"; }',
        ],
        [
          ".a::before { content: '/* x */'; }",
          ".a::before { content: '/* x */'; }",
        ],
        // A backslash escapes the slash, so no comment starts there.
        [".a\\/*b*/ {}", ".a\\/*b*/ {}"],
        // An unquoted url( ends at its parenthesis, however it is written.
        [
          ".a { background: URL( /a/*b*/c.png ); }",
          ".a { background: URL( /a/*b*/c.png ); }",
        ],
        // A comment over several lines of its own goes with them.
        [
          ".a {\n  color: red;\n  /*\n   * Why.\n   */\n  margin: 0;\n}\n",
          ".a {\n  color: red;\n  margin: 0;\n}\n",
        ],
        // Taken out, it would make one name of two.
        ["a/* x */b", "a/**/b"],
        ["/* @license MIT */\n.a {}", "/* @license MIT */\n.a {}"],
        ["/* @preserve */\n.a {}", "/* @preserve */\n.a {}"],
        [".a {}\n/* At the end. */", ".a {}\n"],
      ];

      const script: string = `
        const c = require(${JSON.stringify(ESBUILD_CONFIG)});
        const stylesheets = ${JSON.stringify(
          cases.map((testCase: [string, string]): string => {
            return testCase[0];
          }),
        )};

        console.log(JSON.stringify(stylesheets.map(function (css) {
          return c.removeCSSComments(css);
        })));
      `;

      expect(JSON.parse(runNode(script, "production"))).toEqual(
        cases.map((testCase: [string, string]): string => {
          return testCase[1];
        }),
      );
    });
  });
});
