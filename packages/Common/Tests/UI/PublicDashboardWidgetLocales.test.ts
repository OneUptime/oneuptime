// UX rule: Docs/ux/README.md#in-every-language
import { beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import {
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "../../Types/Dashboard/DashboardLanguage";
import {
  NoBreakLocaleTree,
  withNoBreakSpacesInLocale,
} from "../../Types/NoBreakSpaces";
import { getSourceLiterals } from "../../UI/esbuild-locale-areas";
import {
  getLocaleSentences,
  getRuntimeLocale,
  getSentenceOfKey,
  RuntimeLocaleTree,
} from "../../UI/esbuild-locales";
import { readDashboardSameAsEnglish } from "../Helpers/DashboardLocales";

/*
 * THE WIDGETS' WORDS A PUBLIC DASHBOARD SHIPS (#22102).
 *
 * A public dashboard draws the Dashboard's widgets in its visitor's
 * language, with their words out of the Dashboard's locale files. Whole, a
 * language is 7 to 12 MB; the page's production build ships only the words
 * its own code spells (PublicDashboard/widget-locales.js, over
 * createRuntimeLocalesPlugin's onlySpelled).
 *
 * This runs the page's own esbuild.config.js, with build() swapped for a
 * probe, and builds it as build() does: the plan first, then the bundle,
 * with every language as a file. Common alone is installed where this suite
 * runs, so the page's sources find their packages through it, as in
 * PublicDashboardFirstLoadBuild.test.ts.
 */

const COMMON_DIR: string = path.resolve(__dirname, "..", "..");
const FEATURE_SETS: string = path.resolve(COMMON_DIR, "../App/FeatureSet");
const PUBLIC_DASHBOARD: string = path.join(FEATURE_SETS, "PublicDashboard");
const DASHBOARD: string = path.join(FEATURE_SETS, "Dashboard");
const WIDGETS: string = path.join(
  DASHBOARD,
  "src/Components/Dashboard/Components",
);

const LANGUAGES: Array<string> = SUPPORTED_DASHBOARD_LANGUAGE_CODES.filter(
  (code: string): boolean => {
    return code !== DEFAULT_DASHBOARD_LANGUAGE;
  },
);

// Two builds of the whole page, and every language compressed.
const BUILD_TIMEOUT_MS: number = 10 * 60 * 1000;

/*
 * What a visitor downloads for their language: 45 to 52 KiB of brotli,
 * since the page no longer loads the catalog of widgets (2026-12-30,
 * #22197), where the whole language is some 2 MB. The widgets' words grow
 * with the widgets; a language that comes to more than this has words in it
 * that no widget draws, most likely a module's that a widget now imports:
 * look at what the page spells, and see whether widget-locales.js should
 * leave the module out (NEVER_DRAWN).
 */
const LANGUAGE_BUDGET_BYTES: number = 70 * 1024;

interface PublicBuild {
  // Each language's words, as the page's build ships them.
  words: Record<string, RuntimeLocaleTree>;
  brotliBytes: Record<string, number>;
  // The files the page loads before anything is asked for, and the languages in them.
  filesInFirstLoad: number;
  inFirstLoad: Array<string>;
  // The files with the page's own words (PublicDashboard/src/Locales).
  filesOfOwnWords: Array<"the entry" | "a chunk">;
  // The widgets' sources with bytes in the bundle.
  widgets: Array<string>;
  spelled: Array<string>;
}

let built: PublicBuild;

function readLocale(language: string): RuntimeLocaleTree {
  return JSON.parse(
    fs.readFileSync(
      path.join(DASHBOARD, "src/Locales", `${language}.json`),
      "utf8",
    ),
  ) as RuntimeLocaleTree;
}

const english: RuntimeLocaleTree = readLocale(DEFAULT_DASHBOARD_LANGUAGE);

beforeAll(() => {
  const directory: string = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "public-dashboard-locales-")),
  );
  const answer: string = path.join(directory, "answer.json");
  const script: string = `
    const fs = require("fs");
    const path = require("path");
    const url = require("url");
    const zlib = require("zlib");
    const common = ${JSON.stringify(COMMON_DIR)};
    const esbuild = require(path.join(common, "node_modules/esbuild"));
    const shared = require(path.join(common, "UI/esbuild-config.js"));
    const { planSpelledLocales } = require(path.join(common, "UI/esbuild-locale-areas.js"));
    const { firstLoadOutputs } = require(path.join(common, "Scripts/first-load-budgets.js"));
    let config;
    shared.build = function (built) {
      config = built;
    };
    shared.watch = shared.build;
    require("./esbuild.config.js");

    (async function () {
      const outdir = path.join(${JSON.stringify(directory)}, "dist");
      const build = Object.assign({}, config, {
        alias: Object.assign({}, config.alias, { Common: common }),
        nodePaths: [path.join(common, "node_modules")],
        outdir: outdir,
        logLevel: "error",
        metafile: true,
      });
      const plan = await planSpelledLocales(esbuild, build);
      const result = await esbuild.build(build);
      const outputs = result.metafile.outputs;
      const languageOf = function (name) {
        const input = Object.keys(outputs[name].inputs).find(function (input) {
          return /Dashboard\\/src\\/Locales\\/[A-Za-z-]+\\.json$/.test(input) &&
            outputs[name].inputs[input].bytesInOutput > 0;
        });
        return input ? path.basename(input, ".json") : null;
      };
      const files = {};
      const words = {};
      const brotliBytes = {};
      const widgets = new Set();

      fs.writeFileSync(path.join(outdir, "package.json"), '{"type":"module"}');

      for (const name of Object.keys(outputs)) {
        for (const [input, bytes] of Object.entries(outputs[name].inputs)) {
          if (bytes.bytesInOutput > 0 && /Dashboard\\/src\\/Components\\/Dashboard\\/Components\\//.test(input)) {
            widgets.add(path.basename(input));
          }
        }

        if (!name.endsWith(".js")) {
          continue;
        }

        const file = path.resolve(name);
        const text = fs.readFileSync(file, "utf8");
        const language = languageOf(name);

        if (language) {
          files[language] = file;
          brotliBytes[language] = zlib.brotliCompressSync(text).length;
        }

        // Chunks import each other through publicPath; relative, node finds them.
        fs.writeFileSync(file, text.split('"' + config.publicPath).join('"./'));
      }

      for (const [language, file] of Object.entries(files)) {
        words[language] = (await import(url.pathToFileURL(file).href)).default;
      }

      // esbuild gives every lazily loaded chunk an entryPoint too.
      const entry = Object.keys(outputs).find(function (name) {
        return outputs[name].entryPoint === "src/Index.tsx";
      });

      if (!entry) {
        throw new Error("The build has no entry of src/Index.tsx.");
      }

      const firstLoad = firstLoadOutputs(result.metafile, [entry]);

      const hasOwnWords = function (name) {
        return Object.entries(outputs[name].inputs).some(function (input) {
          return /^src\\/Locales\\/[A-Za-z-]+\\.json$/.test(input[0]) && input[1].bytesInOutput > 0;
        });
      };

      fs.writeFileSync(${JSON.stringify(answer)}, JSON.stringify({
        words: words,
        filesOfOwnWords: Object.keys(outputs).filter(hasOwnWords).map(function (name) {
          return name === entry ? "the entry" : "a chunk";
        }),
        brotliBytes: brotliBytes,
        filesInFirstLoad: firstLoad.length,
        inFirstLoad: firstLoad.map(languageOf).filter(Boolean),
        widgets: Array.from(widgets).sort(),
        spelled: Array.from(plan.spelled),
      }));
    })().catch(function (error) {
      console.error(error);
      process.exit(1);
    });
  `;

  try {
    const environment: NodeJS.ProcessEnv = {
      ...process.env,
      NODE_ENV: "production",
      ONEUPTIME_EDITION: "community",
      // "Common/..." of the page's config, where its packages are not installed.
      NODE_PATH: path.resolve(COMMON_DIR, ".."),
    };

    delete environment["analyze"];

    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: PUBLIC_DASHBOARD,
      env: environment,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    });
    built = JSON.parse(fs.readFileSync(answer, "utf8")) as PublicBuild;
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}, BUILD_TIMEOUT_MS);

describe("the widgets' words a public dashboard ships", () => {
  test("every language but English has a file, which the page does not load before it asks for it", () => {
    expect(
      Object.keys(built.words)
        .filter((language: string): boolean => {
          return language !== DEFAULT_DASHBOARD_LANGUAGE;
        })
        .sort(),
    ).toEqual([...LANGUAGES].sort());
    expect(built.filesInFirstLoad).toBeGreaterThan(20);
    expect(built.inFirstLoad).toEqual([]);
  });

  /*
   * Every release names the entry anew, so a visitor downloads it again.
   * The page's own words, some 37 KiB in 18 languages, are in a file beside
   * it, which a browser keeps until one of them changes (WidgetWords.ts).
   */
  test("the page's own words are not in the file every release names anew", () => {
    expect(built.filesOfOwnWords).toEqual(["a chunk"]);
  });

  test("a language is a small file", () => {
    const over: Array<string> = LANGUAGES.filter((language: string) => {
      return built.brotliBytes[language]! > LANGUAGE_BUDGET_BYTES;
    }).map((language: string): string => {
      return `${language}: ${built.brotliBytes[language]} bytes`;
    });

    expect(over).toEqual([]);
  });

  /*
   * What the issue names: column headings and an empty list's line, in the
   * words the same widgets have on the project's own dashboards.
   */
  test.each([
    ["de", "Title", "Titel"],
    ["de", "State", "Status"],
    ["de", "No incidents found", "Keine Vorfälle gefunden"],
    ["ja", "No incidents found", "インシデントが見つかりません"],
  ])("%s has %s", (language: string, sentence: string, words: string) => {
    expect(readLocale(language)[sentence]).toBe(words);
    expect(built.words[language]![sentence]).toBe(words);
  });

  test.each(LANGUAGES)(
    "%s says each word as the project's own dashboards do, set as a line is set",
    (language: string) => {
      const whole: RuntimeLocaleTree = withNoBreakSpacesInLocale({
        locale: getRuntimeLocale({
          language,
          fallbackLanguage: DEFAULT_DASHBOARD_LANGUAGE,
          locale: readLocale(language),
          fallback: english,
          sameAsEnglish: readDashboardSameAsEnglish(language),
        }) as NoBreakLocaleTree,
        language,
        english: getRuntimeLocale({
          language: DEFAULT_DASHBOARD_LANGUAGE,
          fallbackLanguage: DEFAULT_DASHBOARD_LANGUAGE,
          locale: english,
        }) as NoBreakLocaleTree,
      }) as RuntimeLocaleTree;
      const shipped: RuntimeLocaleTree = built.words[language]!;
      const different: Array<string> = [];

      for (const [key, words] of Object.entries(shipped)) {
        const expected: unknown = whole[key];
        const isSame: boolean =
          typeof words === "string"
            ? words === expected
            : // A nested branch holds only the entries the page reads.
              Object.entries(words as RuntimeLocaleTree).every(
                ([name, value]: [string, unknown]): boolean => {
                  return (
                    JSON.stringify((expected as RuntimeLocaleTree)[name]) ===
                    JSON.stringify(value)
                  );
                },
              );

        if (!isSame) {
          different.push(key);
        }
      }

      expect(different).toEqual([]);
      expect(Object.keys(shipped).length).toBeGreaterThan(2000);
      expect(Object.keys(shipped).length).toBeLessThan(
        Object.keys(whole).length / 8,
      );
    },
  );

  /*
   * The words are read from the bundle, so they are only as good as that
   * reading. Here they are read a second way: each sentence of the locale
   * files that the source of a widget in the bundle writes is among them.
   */
  test("has every sentence a widget's source writes", () => {
    const sentences: Set<string> = getLocaleSentences(english);
    const spelled: Set<string> = new Set(built.spelled);
    const missing: Array<string> = [];

    expect(built.widgets.length).toBeGreaterThan(50);

    for (const widget of built.widgets) {
      for (const text of getSourceLiterals(
        fs.readFileSync(path.join(WIDGETS, widget), "utf8"),
      )) {
        if (
          sentences.has(getSentenceOfKey(text, sentences)) &&
          !spelled.has(text)
        ) {
          missing.push(`${widget}: ${text}`);
        }
      }
    }

    expect(missing).toEqual([]);
  });

  test("has the words a Markdown widget reads by a path", () => {
    expect(
      (built.words["de"]!["markdownCallouts"] as RuntimeLocaleTree)["note"],
    ).toBe((readLocale("de")["markdownCallouts"] as RuntimeLocaleTree)["note"]);
  });

  // Each is a sentence of the locale files, so its absence says something.
  test.each([
    ["a widget's settings, which only an editor opens", "Delete Widget"],
    ["the form in them, which only they load", "Group By Attributes"],
    ["the title of a record's column", "Acknowledged By Actor Type"],
  ])("leaves out %s", (_what: string, sentence: string) => {
    expect(readLocale("de")[sentence]).toEqual(expect.any(String));
    expect(built.spelled).not.toContain(sentence);
    expect(built.words["de"]![sentence]).toBeUndefined();
  });
});
