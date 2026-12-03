import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  getAreaShardLoaders,
  loadLocaleAreaResource,
  LocaleModule,
  LocaleShardLoader,
} from "../../FeatureSet/Dashboard/src/Utils/I18nLocaleLoader";

/*
 * A production build of the Dashboard ships each language but English in
 * parts (#12408): its core, loaded before the first render, and the words
 * of each area src/App.tsx loads lazily, loaded with the area's code by
 * withLocaleArea (src/Utils/LocaleAreas.ts). The build reads which areas
 * App.tsx names in a withLocaleArea call, as it imports them; the words of
 * any other import load with the core (Common/UI/esbuild-locale-areas.js),
 * which then grows by them. So every lazy import of App.tsx is held to it
 * here, and the loader to the shape of a language's chunk.
 */

const APP_SOURCE: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "App.tsx",
);

function stripComments(raw: string): string {
  return raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function matchesOf(pattern: RegExp, source: string): Array<RegExpExecArray> {
  const found: Array<RegExpExecArray> = [];
  let match: RegExpExecArray | null = pattern.exec(source);

  while (match !== null) {
    found.push(match);
    match = pattern.exec(source);
  }

  return found;
}

describe("src/App.tsx's lazy imports", () => {
  const source: string = stripComments(fs.readFileSync(APP_SOURCE, "utf8"));

  // Every import() of a module but a type's (typeof import("...")).
  const imports: Array<string> = matchesOf(
    /(?<!typeof\s*)\bimport\(\s*["']([^"']+)["']\s*\)/g,
    source,
  ).map((match: RegExpExecArray) => {
    return match[1] as string;
  });

  const wrapped: Array<RegExpExecArray> = matchesOf(
    /withLocaleArea\(\s*["']([^"']+)["']\s*,\s*\(\)\s*=>\s*\{\s*return\s+import\(\s*["']([^"']+)["']\s*\)/g,
    source,
  );

  test("are each loaded with their words: withLocaleArea, named as the import is written", () => {
    // The reading found App.tsx's routes (guards against it moving).
    expect(imports.length).toBeGreaterThan(50);

    expect(
      wrapped
        .filter((match: RegExpExecArray) => {
          return match[1] !== match[2];
        })
        .map((match: RegExpExecArray) => {
          return `${match[1]} names ${match[2]}`;
        }),
    ).toEqual([]);
    expect(
      wrapped
        .map((match: RegExpExecArray) => {
          return match[2] as string;
        })
        .sort(),
    ).toEqual([...imports].sort());
  });

  test("withLocaleArea comes from the module free of side effects, so App.tsx starts no i18next of its own", () => {
    expect(source).toMatch(
      /import\s*\{\s*withLocaleArea\s*\}\s*from\s*["']\.\/Utils\/LocaleAreas["']/,
    );
  });
});

describe("a language chunk's shards, by area (getAreaShardLoaders)", () => {
  const first: LocaleShardLoader = async () => {
    return { default: { "Logs page": "Protokollseite" } };
  };
  const second: LocaleShardLoader = async () => {
    return { default: { "Shared by logs and traces": "Geteilt" } };
  };

  test("are the loaders its areaShards hands the area", () => {
    const imported: LocaleModule = {
      default: { Home: "Startseite" },
      areaShards: { "./Routes/LogsRoutes": [first, second] },
    };

    expect(getAreaShardLoaders(imported, "./Routes/LogsRoutes")).toEqual([
      first,
      second,
    ]);
  });

  test("are none for an area it holds nothing more for, or from a language loaded whole", () => {
    expect(
      getAreaShardLoaders(
        { default: {}, areaShards: { "./Routes/LogsRoutes": [first] } },
        "./Routes/TracesRoutes",
      ),
    ).toEqual([]);
    expect(
      getAreaShardLoaders(
        { default: { Home: "Startseite" } },
        "./Routes/LogsRoutes",
      ),
    ).toEqual([]);
  });

  test("are none where a locale file read as a module has words under that name, or the table is not its own", () => {
    // A test's import of a locale file, whose top-level keys read as exports.
    const asWords: LocaleModule = {
      areaShards: { "./Routes/LogsRoutes": "Protokolle" } as never,
    };
    const notLoaders: LocaleModule = {
      areaShards: { "./Routes/LogsRoutes": [first, "second"] } as never,
    };

    expect(getAreaShardLoaders(asWords, "./Routes/LogsRoutes")).toEqual([]);
    expect(getAreaShardLoaders(notLoaders, "./Routes/LogsRoutes")).toEqual([]);
    expect(
      getAreaShardLoaders(
        { areaShards: "Bereiche" as never },
        "./Routes/LogsRoutes",
      ),
    ).toEqual([]);
    expect(getAreaShardLoaders({ areaShards: {} }, "toString")).toEqual([]);
  });
});

describe("an area's words in a language (loadLocaleAreaResource)", () => {
  test("are nothing in English, nor in a language the Dashboard is not written in", async () => {
    await expect(
      loadLocaleAreaResource("en", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
    await expect(
      loadLocaleAreaResource("xx", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
    await expect(
      loadLocaleAreaResource("../../package", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
  });

  test("are nothing more than the language where it loads whole, as here and in a development build", async () => {
    await expect(
      loadLocaleAreaResource("de", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
  });
});
