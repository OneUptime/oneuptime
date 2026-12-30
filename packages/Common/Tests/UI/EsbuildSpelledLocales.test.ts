import { afterAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import {
  describeSpelledPlan,
  planSpelledLocales,
} from "../../UI/esbuild-locale-areas";
import {
  createRuntimeLocalesPlugin,
  getLocaleAreasHandle,
  getLocaleModule,
  getLocaleSentences,
  getNestedPaths,
  getRuntimeLocale,
  getSpelledLocale,
  getSpelledLocalesHandle,
  NO_BREAK_SPACES_SET_EXPORT,
  OnlySpelledOptions,
  RuntimeLocalesPlugin,
  RuntimeLocaleTree,
  SAME_AS_ENGLISH_MARK,
  SpelledLocalesHandle,
  SpelledLocalesPlan,
} from "../../UI/esbuild-locales";

/*
 * ONLY THE WORDS A FRONTEND SPELLS (#22102).
 *
 * A public dashboard draws the Dashboard's widgets, and needs their words
 * out of the Dashboard's locale files, 7 to 12 MB a language. Its
 * production build ships of each language only the words the page's own
 * code spells (createRuntimeLocalesPlugin's onlySpelled), read from a first
 * build of the bundle (planSpelledLocales).
 *
 * What a language keeps, the plugin's modules and the plan run here
 * in-process. build() runs in a node subprocess on a small frontend of its
 * own, as in EsbuildLocaleAreas.test.ts: esbuild refuses to load under
 * Common's jsdom jest environment. The public dashboard's real build is in
 * PublicDashboardWidgetLocales.test.ts.
 */

const COMMON_DIR: string = path.resolve(__dirname, "..", "..");
const ESBUILD_CONFIG: string = path.join(COMMON_DIR, "UI", "esbuild-config.js");
const ESBUILD_LOCALES: string = path.join(
  COMMON_DIR,
  "UI",
  "esbuild-locales.js",
);

// A build in a child process takes a while.
const BUILD_TIMEOUT_MS: number = 5 * 60 * 1000;

// What a build names a language's chunk.
const LANGUAGE_FILE: RegExp = /^(de|fr)-[A-Z0-9]{8}\.js$/;

const EMPTY_LOCALE: string = "export default {};\n";
const EMPTY_MODULE: string = "module.exports = {};\n";

const temporaryRoots: Array<string> = [];

function makeTemporaryDirectory(): string {
  // realpath: a /tmp symlink must not make paths compare unequal.
  const directory: string = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-spelled-locales-")),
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

const ENGLISH: RuntimeLocaleTree = {
  Title: "Title",
  State: "State",
  "Widget settings": "Widget settings",
  "{{count}} incidents": "{{count}} incidents",
  "{{count}} incidents_one": "{{count}} incident",
  "{{count}} files": "{{count}} files",
  "{{count}} files_one": "{{count}} file",
  callouts: { note: "Note", tip: "Tip" },
  navbar: { items: { home: "Home" } },
};

const GERMAN: RuntimeLocaleTree = {
  Title: "Titel",
  // Left in English: the fallback reads the same, so no build ships it.
  State: "State",
  "Widget settings": "Widget-Einstellungen",
  "{{count}} incidents": "{{count}} Vorfälle",
  "{{count}} incidents_one": "{{count}} Vorfall",
  "{{count}} files": "{{count}} Dateien",
  "{{count}} files_one": "{{count}} Datei",
  callouts: { note: "Hinweis", tip: "Tipp" },
  navbar: { items: { home: "Startseite" } },
};

function planOf(...spelled: Array<string>): SpelledLocalesPlan {
  return {
    sentences: getLocaleSentences(ENGLISH),
    spelled: new Set(spelled),
    digest: spelled.join("|"),
  };
}

describe("getNestedPaths: the names code reads nested entries by", () => {
  test("each nested string's keys, joined with dots; no flat key", () => {
    expect(Array.from(getNestedPaths(ENGLISH)).sort()).toEqual([
      "callouts.note",
      "callouts.tip",
      "navbar.items.home",
    ]);
    expect(Array.from(getNestedPaths({ "Save.": "Save." }))).toEqual([]);
  });
});

describe("getSpelledLocale: what a language keeps", () => {
  test("a sentence with its plural forms, and a nested entry by its path; nothing else", () => {
    expect(
      getSpelledLocale(
        GERMAN,
        planOf("Title", "{{count}} incidents", "callouts.note"),
      ),
    ).toEqual({
      Title: "Titel",
      "{{count}} incidents": "{{count}} Vorfälle",
      "{{count}} incidents_one": "{{count}} Vorfall",
      callouts: { note: "Hinweis" },
    });
  });

  test("a plural form's mark goes with its sentence", () => {
    const marked: RuntimeLocaleTree = {
      "{{count}} incidents_one": "{{count}} incident",
      [`{{count}} incidents_one${SAME_AS_ENGLISH_MARK}`]: "{{count}} incident",
      [`{{count}} files_one${SAME_AS_ENGLISH_MARK}`]: "{{count}} file",
    };

    expect(getSpelledLocale(marked, planOf("{{count}} incidents"))).toEqual({
      "{{count}} incidents_one": "{{count}} incident",
      [`{{count}} incidents_one${SAME_AS_ENGLISH_MARK}`]: "{{count}} incident",
    });
  });

  test("a nested entry is not kept by its last key, nor its whole branch by one entry", () => {
    expect(getSpelledLocale(GERMAN, planOf("home", "navbar"))).toEqual({});
    expect(getSpelledLocale(GERMAN, planOf("callouts.tip"))).toEqual({
      callouts: { tip: "Tipp" },
    });
  });

  test("keeps the locale's order, and leaves what it was given alone", () => {
    const before: string = JSON.stringify(GERMAN);
    const kept: RuntimeLocaleTree = getSpelledLocale(
      GERMAN,
      planOf("{{count}} incidents", "Widget settings", "Title"),
    );

    expect(Object.keys(kept)).toEqual([
      "Title",
      "Widget settings",
      "{{count}} incidents",
      "{{count}} incidents_one",
    ]);
    expect(JSON.stringify(GERMAN)).toBe(before);
  });
});

/*
 * The plugin as esbuild runs it: each onLoad callback it registers, by the
 * filter esbuild would ask it through.
 */
interface LoadResult {
  contents: string;
  loader: string;
}

type Load = (filePath: string) => LoadResult | undefined;

function loadOf(plugin: RuntimeLocalesPlugin): Load {
  const loads: Array<{
    filter: RegExp;
    namespace: string;
    callback: (args: { path: string }) => LoadResult | undefined;
  }> = [];

  plugin.setup({
    onResolve: (): void => {
      // No language ships in parts here.
    },
    onLoad: (
      options: { filter: RegExp; namespace: string },
      callback: (args: { path: string }) => LoadResult | undefined,
    ): void => {
      loads.push({ ...options, callback });
    },
  });

  return (filePath: string): LoadResult | undefined => {
    for (const load of loads) {
      if (load.namespace === "file" && load.filter.test(filePath)) {
        const result: LoadResult | undefined = load.callback({
          path: filePath,
        });

        if (result) {
          return result;
        }
      }
    }

    return undefined;
  };
}

interface PluginFixture {
  root: string;
  locales: string;
  settings: string;
  models: string;
  plugin: RuntimeLocalesPlugin;
  handle: SpelledLocalesHandle;
  load: Load;
}

function pluginFixture(): PluginFixture {
  const root: string = makeTemporaryDirectory();
  const locales: string = path.join(root, "src", "Locales");

  write(locales, "en.json", JSON.stringify(ENGLISH));
  write(locales, "de.json", JSON.stringify(GERMAN));

  const settings: string = write(root, "src/Settings.tsx", "export {};\n");
  const models: string = path.join(root, "src", "Models");

  write(models, "Incident.ts", "export {};\n");

  const plugin: RuntimeLocalesPlugin = createRuntimeLocalesPlugin({
    localesDirectory: locales,
    fallbackLanguage: "en",
    onlySpelled: { except: [settings, models] },
  });

  return {
    root,
    locales,
    settings,
    models,
    plugin,
    handle: getSpelledLocalesHandle(plugin) as SpelledLocalesHandle,
    load: loadOf(plugin),
  };
}

const SHIPPED_GERMAN: RuntimeLocaleTree = getRuntimeLocale({
  language: "de",
  fallbackLanguage: "en",
  locale: GERMAN,
  fallback: ENGLISH,
});

describe("the locales plugin made with onlySpelled", () => {
  test("ships each language whole until a plan comes, empty while the build reads the code, then only the words the plan names - English whole all along", () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");
    const english: string = path.join(fixture.locales, "en.json");
    const whole: string = getLocaleModule(SHIPPED_GERMAN);

    expect(fixture.load(german)!.contents).toBe(whole);

    fixture.handle.analyze();
    expect(fixture.load(german)!.contents).toBe(EMPTY_LOCALE);
    expect(fixture.load(english)!.contents).toBe(EMPTY_LOCALE);

    fixture.handle.keepSpelled(planOf("Title", "callouts.tip"));
    expect(fixture.load(german)!.contents).toBe(
      getLocaleModule({ Title: "Titel", callouts: { tip: "Tipp" } }),
    );
    expect(fixture.load(english)!.contents).toBe(
      getLocaleModule(
        getRuntimeLocale({
          language: "en",
          fallbackLanguage: "en",
          locale: ENGLISH,
        }),
      ),
    );

    fixture.handle.whole();
    expect(fixture.load(german)!.contents).toBe(whole);
  });

  test("a language made for one plan is not served for another", () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");

    fixture.handle.keepSpelled(planOf("Title"));

    const first: LoadResult = fixture.load(german)!;

    expect(fixture.load(german)).toBe(first);

    fixture.handle.keepSpelled(planOf("Title", "Widget settings"));
    expect(fixture.load(german)!.contents).toBe(
      getLocaleModule({
        Title: "Titel",
        "Widget settings": "Widget-Einstellungen",
      }),
    );
  });

  test("an excepted module, and each under an excepted directory, is empty while the build reads the code - and is esbuild's own at any other time", () => {
    const fixture: PluginFixture = pluginFixture();
    const excepted: Array<string> = [
      fixture.settings,
      path.join(fixture.models, "Incident.ts"),
      path.join(fixture.models, "Deep", "Alert.ts"),
    ];
    // Beside an excepted path, its name longer or shorter: not excepted.
    const others: Array<string> = [
      path.join(fixture.root, "src", "Settings.tsx.old.ts"),
      path.join(fixture.root, "src", "ModelsOfOurs", "Incident.ts"),
      path.join(fixture.root, "src", "Widget.tsx"),
    ];

    for (const filePath of excepted) {
      expect(fixture.load(filePath)).toBeUndefined();
    }

    fixture.handle.analyze();

    for (const filePath of excepted) {
      expect(fixture.load(filePath)).toEqual({
        contents: EMPTY_MODULE,
        loader: "js",
      });
    }

    for (const filePath of others) {
      expect(fixture.load(filePath)).toBeUndefined();
    }

    fixture.handle.keepSpelled(planOf("Title"));

    for (const filePath of excepted) {
      expect(fixture.load(filePath)).toBeUndefined();
    }
  });

  test("an excepted path that is not there fails the build: a file that moved cannot bring its words back unseen", () => {
    const fixture: PluginFixture = pluginFixture();
    const plugin: RuntimeLocalesPlugin = createRuntimeLocalesPlugin({
      localesDirectory: fixture.locales,
      fallbackLanguage: "en",
      onlySpelled: { except: [path.join(fixture.root, "src", "Gone.tsx")] },
    });

    expect(() => {
      return loadOf(plugin);
    }).toThrow("Gone.tsx");
  });

  test("is still an esbuild plugin: its name and setup alone, its handle kept apart from the areas'", () => {
    const fixture: PluginFixture = pluginFixture();

    expect(Object.keys(fixture.plugin).sort()).toEqual(["name", "setup"]);
    expect(fixture.handle.readFallback()).toEqual(ENGLISH);
    expect(getLocaleAreasHandle(fixture.plugin)).toBeUndefined();
    expect(getSpelledLocalesHandle(null)).toBeUndefined();
    expect(
      getSpelledLocalesHandle(
        createRuntimeLocalesPlugin({
          localesDirectory: fixture.locales,
          fallbackLanguage: "en",
        }),
      ),
    ).toBeUndefined();
  });

  test("refuses options it cannot ship by", () => {
    const fixture: PluginFixture = pluginFixture();
    const make: (options: Record<string, unknown>) => RuntimeLocalesPlugin = (
      options: Record<string, unknown>,
    ): RuntimeLocalesPlugin => {
      return createRuntimeLocalesPlugin({
        localesDirectory: fixture.locales,
        fallbackLanguage: "en",
        ...options,
      });
    };

    expect(() => {
      return make({ onlySpelled: true as unknown as OnlySpelledOptions });
    }).toThrow('"onlySpelled" must be an object');
    expect(() => {
      return make({ onlySpelled: { except: fixture.settings } });
    }).toThrow('"onlySpelled.except" must be a list of paths');
    expect(() => {
      return make({ onlySpelled: { except: ["src/Settings.tsx"] } });
    }).toThrow('"onlySpelled.except" must be absolute');
    expect(() => {
      return make({ onlySpelled: {}, areas: { importer: fixture.settings } });
    }).toThrow('takes neither "areas" nor "shipsWholeLocales"');
    expect(() => {
      return make({ onlySpelled: {}, shipsWholeLocales: true });
    }).toThrow('takes neither "areas" nor "shipsWholeLocales"');
    expect(getSpelledLocalesHandle(make({ onlySpelled: {} }))).toBeDefined();
  });
});

describe("planSpelledLocales: the words a build's code spells, read from a first build that writes nothing", () => {
  type Build = (options: Record<string, unknown>) => Promise<unknown>;

  function scripts(
    root: string,
    files: Record<string, string>,
  ): { metafile: unknown; outputFiles: Array<{ path: string; text: string }> } {
    return {
      metafile: { inputs: {}, outputs: {} },
      outputFiles: Object.entries(files).map(
        ([name, text]: [string, string]) => {
          return { path: path.join(root, "dist", name), text };
        },
      ),
    };
  }

  test("every sentence and path its scripts spell, in whichever chunk; the plugin ships by it from then on", async () => {
    const fixture: PluginFixture = pluginFixture();
    const german: string = path.join(fixture.locales, "de.json");
    const seen: Array<{
      options: Record<string, unknown>;
      german: string;
      settings: string | undefined;
    }> = [];
    const build: Build = async (
      options: Record<string, unknown>,
    ): Promise<unknown> => {
      seen.push({
        options,
        german: fixture.load(german)!.contents,
        settings: fixture.load(fixture.settings)?.contents,
      });

      return scripts(fixture.root, {
        "Index.js": 'const a=["Title",`{{count}} incidents`];',
        "List.js": 'export default {State:1,note:t("callouts.note")};',
        // Not a script: what a stylesheet or a source map holds is no word the page draws.
        "Index.css": '.a::after{content:"Widget settings"}',
      });
    };

    const plan: SpelledLocalesPlan | null = await planSpelledLocales(
      { build },
      {
        plugins: [fixture.plugin],
        entryPoints: { Index: "src/Index.ts" },
        absWorkingDir: fixture.root,
        write: true,
        logLevel: "info",
        // A development build's: its first build is read as a production one's is.
        minify: false,
        sourcemap: "inline",
      },
    );

    expect(seen).toHaveLength(1);
    expect(seen[0]!.options).toMatchObject({
      write: false,
      metafile: true,
      logLevel: "error",
      minify: true,
      sourcemap: false,
    });
    expect([seen[0]!.german, seen[0]!.settings]).toEqual([
      EMPTY_LOCALE,
      EMPTY_MODULE,
    ]);
    expect(Array.from(plan!.spelled).sort()).toEqual([
      "State",
      "Title",
      "callouts.note",
      "{{count}} incidents",
    ]);
    expect(plan!.sentences).toEqual(getLocaleSentences(ENGLISH));
    expect(fixture.load(german)!.contents).toBe(
      getLocaleModule({
        Title: "Titel",
        "{{count}} incidents": "{{count}} Vorfälle",
        "{{count}} incidents_one": "{{count}} Vorfall",
        callouts: { note: "Hinweis" },
      }),
    );
  });

  test("two plans of the same words are the same plan, whatever order they were read in", async () => {
    const digests: Array<string> = [];

    for (const files of [
      { "A.js": 't("Title")', "B.js": 't("State")' },
      { "A.js": 't("State")', "B.js": 't("Title")' },
      { "A.js": 't("Title")' },
    ]) {
      const fixture: PluginFixture = pluginFixture();
      const plan: SpelledLocalesPlan | null = await planSpelledLocales(
        {
          build: async (): Promise<unknown> => {
            return scripts(fixture.root, files as Record<string, string>);
          },
        },
        { plugins: [fixture.plugin], absWorkingDir: fixture.root },
      );

      digests.push(plan!.digest);
    }

    expect(digests[0]).toBe(digests[1]);
    expect(digests[2]).not.toBe(digests[0]);
  });

  test("leaves the plugin shipping each language whole when the first build fails", async () => {
    const fixture: PluginFixture = pluginFixture();

    await expect(
      planSpelledLocales(
        {
          build: async (): Promise<unknown> => {
            throw new Error("The first build failed");
          },
        },
        { plugins: [fixture.plugin], absWorkingDir: fixture.root },
      ),
    ).rejects.toThrow("The first build failed");
    expect(fixture.load(path.join(fixture.locales, "de.json"))!.contents).toBe(
      getLocaleModule(SHIPPED_GERMAN),
    );
  });

  test("is nothing for a build no plugin asks for, and refuses two that do", async () => {
    let builds: number = 0;
    const esbuild: { build: Build } = {
      build: async (): Promise<unknown> => {
        builds++;
        return scripts("/", {});
      },
    };
    const plain: PluginFixture = pluginFixture();

    await expect(planSpelledLocales(esbuild, {})).resolves.toBeNull();
    await expect(
      planSpelledLocales(esbuild, {
        plugins: [
          createRuntimeLocalesPlugin({
            localesDirectory: plain.locales,
            fallbackLanguage: "en",
            areas: { importer: plain.settings },
          }),
        ],
      }),
    ).resolves.toBeNull();
    await expect(
      planSpelledLocales(esbuild, {
        plugins: [pluginFixture().plugin, pluginFixture().plugin],
      }),
    ).rejects.toThrow("more than one locales plugin of the build asks");
    expect(builds).toBe(0);
  });

  test("a build says how much of a language it ships", () => {
    const sentences: Set<string> = new Set(
      Array.from({ length: 67793 }, (_: unknown, index: number) => {
        return `${index}`;
      }),
    );

    expect(
      describeSpelledPlan({
        sentences,
        spelled: new Set(Array.from(sentences).slice(0, 3669)),
      }),
    ).toBe("3,669 of 67,793 sentences, the ones its code spells");
  });
});

// French sets a colon apart from the word before it, with a space that must not break.
const FRENCH: RuntimeLocaleTree = {
  Title: "Titre : nom",
  "Widget settings": "Paramètres : widget",
  "{{count}} incidents": "Incidents : {{count}}",
  "{{count}} incidents_one": "Incident : {{count}}",
  callouts: { note: "Remarque : lisez" },
};

interface LanguageModule {
  words: RuntimeLocaleTree;
  // Whether the module says the build set its words as it sets a line.
  noBreakSpacesSet: unknown;
}

interface FixtureRun {
  output: string;
  languages: Record<string, LanguageModule>;
}

/*
 * build() of a frontend of the public dashboard's shape, in a child
 * process: an entry that loads a board lazily, whose widget spells its
 * words; the settings it never opens, with a form only they load; and
 * records whose every column has a title.
 */
function buildFixture(nodeEnvironment: string): FixtureRun {
  const root: string = makeTemporaryDirectory();
  const outdir: string = path.join(root, "public", "dist");

  write(root, "dashboard/Locales/en.json", JSON.stringify(ENGLISH));
  write(root, "dashboard/Locales/de.json", JSON.stringify(GERMAN));
  write(root, "dashboard/Locales/fr.json", JSON.stringify(FRENCH));
  write(
    root,
    "dashboard/Models/Incident.ts",
    'export default class Incident { public title: string = "{{count}} files"; }\n',
  );
  write(
    root,
    "dashboard/Settings.ts",
    'import form from "./Form";\nexport const settings: Array<string> = ["Widget settings", ...form];\n',
  );
  write(
    root,
    "dashboard/Form.ts",
    'const form: Array<string> = ["navbar.items.home"];\nexport default form;\n',
  );
  write(
    root,
    "dashboard/Widget.ts",
    [
      'import Incident from "./Models/Incident";',
      'export const words: Array<string> = ["Ti" + "tle", "{{count}} incidents", "callouts.note"];',
      "export const model: string = new Incident().title;",
      'export const openSettings = (): Promise<unknown> => { return import("./Settings"); };',
      "",
    ].join("\n"),
  );
  write(
    root,
    "src/Index.ts",
    [
      "export const load = (code: string): Promise<unknown> => {",
      "  return import(`../dashboard/Locales/${code}.json`);",
      "};",
      'export const board = (): Promise<unknown> => { return import("../dashboard/Widget"); };',
      "",
    ].join("\n"),
  );

  const script: string = `
    const path = require("path");
    const { createConfig, build } = require(${JSON.stringify(ESBUILD_CONFIG)});
    const { createRuntimeLocalesPlugin } = require(${JSON.stringify(ESBUILD_LOCALES)});
    const root = process.cwd();
    build(createConfig({
      serviceName: "Fixture",
      publicPath: "/fixture/dist/",
      entryPoint: path.join(root, "src", "Index.ts"),
      outdir: ${JSON.stringify(outdir)},
      additionalPlugins: [
        createRuntimeLocalesPlugin({
          localesDirectory: path.join(root, "dashboard", "Locales"),
          fallbackLanguage: "en",
          setsNoBreakSpaces: true,
          onlySpelled: {
            except: [
              path.join(root, "dashboard", "Settings.ts"),
              path.join(root, "dashboard", "Models"),
            ],
          },
        }),
      ],
    }), "Fixture").then(function () {
      process.exit(0);
    });
  `;
  const environment: NodeJS.ProcessEnv = {
    ...process.env,
    NODE_ENV: nodeEnvironment,
  };

  delete environment["analyze"];

  const result: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    ["-e", script],
    { cwd: root, encoding: "utf8", env: environment },
  );

  expect([result.status, fs.existsSync(outdir)]).toEqual([0, true]);

  // As a browser loads them: ES modules, which find each other from their folder.
  const loaded: string = path.join(root, "loaded");
  const languages: Record<string, string> = {};

  write(loaded, "package.json", '{"type":"module"}');

  for (const name of fs.readdirSync(outdir)) {
    if (name.endsWith(".js")) {
      write(
        loaded,
        name,
        fs
          .readFileSync(path.join(outdir, name), "utf8")
          .split('"/fixture/dist/')
          .join('"./'),
      );
    }

    const language: RegExpExecArray | null = LANGUAGE_FILE.exec(name);

    if (language) {
      languages[language[1] as string] = path.join(loaded, name);
    }
  }

  const read: string = `
    const url = require("url");
    (async function () {
      const languages = {};
      for (const [language, file] of Object.entries(${JSON.stringify(languages)})) {
        const module = await import(url.pathToFileURL(file).href);
        languages[language] = {
          words: module.default,
          noBreakSpacesSet: module.${NO_BREAK_SPACES_SET_EXPORT},
        };
      }
      console.log(JSON.stringify(languages));
    })();
  `;

  return {
    output: `${result.stdout}${result.stderr}`,
    languages: JSON.parse(
      childProcess.execFileSync(process.execPath, ["-e", read], {
        encoding: "utf8",
      }),
    ) as FixtureRun["languages"],
  };
}

describe("build(): a frontend whose locales plugin asks for the words its code spells", () => {
  test(
    "a production build ships a language's words of the board, set as a line is, and none that only its settings or its records spell",
    () => {
      const run: FixtureRun = buildFixture("production");

      expect(run.output).toContain(
        "🌐 Fixture languages: 3 of 5 sentences, the ones its code spells",
      );
      // "Title" is written in two strings, which the build makes one.
      expect(run.languages).toEqual({
        de: {
          words: {
            Title: "Titel",
            "{{count}} incidents": "{{count}} Vorfälle",
            "{{count}} incidents_one": "{{count}} Vorfall",
            callouts: { note: "Hinweis" },
          },
          noBreakSpacesSet: true,
        },
        fr: {
          words: {
            Title: "Titre\u00A0: nom",
            "{{count}} incidents": "Incidents\u00A0: {{count}}",
            "{{count}} incidents_one": "Incident\u00A0: {{count}}",
            callouts: { note: "Remarque\u00A0: lisez" },
          },
          noBreakSpacesSet: true,
        },
      });
    },
    BUILD_TIMEOUT_MS,
  );

  test(
    "a development build ships the same words, not 17 languages whole each time a file is saved",
    () => {
      const run: FixtureRun = buildFixture("development");

      expect(run.output).toContain(
        "🌐 Fixture languages: 3 of 5 sentences, the ones its code spells",
      );
      expect(run.languages["de"]).toEqual({
        words: {
          Title: "Titel",
          "{{count}} incidents": "{{count}} Vorfälle",
          "{{count}} incidents_one": "{{count}} Vorfall",
          callouts: { note: "Hinweis" },
        },
        noBreakSpacesSet: true,
      });
      expect(run.languages["fr"]!.words["Widget settings"]).toBeUndefined();
    },
    BUILD_TIMEOUT_MS,
  );
});
