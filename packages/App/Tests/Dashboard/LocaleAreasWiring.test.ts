import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import {
  getAreaShardLoaders,
  loadLocaleArea,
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

/*
 * The command palette and Ask AI, which every page mounts, are areas of
 * App.tsx's (#12651): their words load with them, not with every
 * language's core before every page's first render. The build can tell an
 * area only where App.tsx alone loads it: an import() of one anywhere else
 * in the first load - in what stands in for it, as there was - makes it no
 * area, and its words go back to the core (esbuild-locale-areas.js).
 */
describe("the command palette and Ask AI (#12651)", () => {
  const DASHBOARD_SRC: string = path.dirname(APP_SOURCE);
  const SHELL_SURFACES: ReadonlyArray<string> = [
    "./Components/AIChat/AskAiPanel",
    "./Components/CommandPalette/DashboardCommandPalette",
  ];
  const source: string = stripComments(fs.readFileSync(APP_SOURCE, "utf8"));

  const SOURCE_FILE: RegExp = /\.tsx?$/;

  // Every .ts and .tsx file under a folder.
  const sourcesUnder: (folder: string) => Array<string> = (
    folder: string,
  ): Array<string> => {
    const found: Array<string> = [];

    for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
      const at: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        found.push(...sourcesUnder(at));
      } else if (SOURCE_FILE.test(entry.name)) {
        found.push(at);
      }
    }

    return found;
  };

  /*
   * What a module loads: its static imports and re-exports but for a
   * type's, its import()s but for a type's (typeof import("...")), and its
   * require()s.
   */
  const loadedBy: (code: string) => Array<string> = (
    code: string,
  ): Array<string> => {
    const specifiers: Array<string> = [];

    for (const pattern of [
      /\bimport\s+(?!type\b)[^;]*?\bfrom\s*["']([^"']+)["']/g,
      /\bexport\s+(?!type\b)[^;]*?\bfrom\s*["']([^"']+)["']/g,
      /(?<!typeof\s*)\bimport\(\s*["']([^"']+)["']\s*\)/g,
      /\brequire\(\s*["']([^"']+)["']\s*\)/g,
    ]) {
      for (const match of matchesOf(pattern, code)) {
        specifiers.push(match[1] as string);
      }
    }

    return specifiers;
  };

  test("are each an area of App.tsx's, handed to what stands in for it", () => {
    for (const surface of SHELL_SURFACES) {
      const named: string = escapeRegExp(surface);

      expect(source).toMatch(
        new RegExp(
          `withLocaleArea\\(\\s*["']${named}["']\\s*,\\s*\\(\\)\\s*=>\\s*\\{\\s*return\\s+import\\(\\s*["']${named}["']\\s*\\)`,
        ),
      );
    }

    expect(source).toMatch(/<LazyAskAiPanel\s+panel=\{askAiPanel\}\s*\/>/);
    expect(source).toMatch(
      /<LazyDashboardCommandPalette\s+palette=\{commandPalette\}/,
    );
  });

  test("are loaded by no other module of the Dashboard's, statically or lazily, but for their types", () => {
    const surfaces: Set<string> = new Set(
      SHELL_SURFACES.map((surface: string): string => {
        return path.resolve(DASHBOARD_SRC, surface);
      }),
    );
    const files: Array<string> = sourcesUnder(DASHBOARD_SRC);
    const loaders: Array<string> = [];

    // The reading found the Dashboard's modules, and the stand-ins among them.
    expect(files.length).toBeGreaterThan(500);
    expect(
      files.some((file: string): boolean => {
        return file.endsWith(path.join("AIChat", "LazyAskAiPanel.tsx"));
      }),
    ).toBe(true);

    for (const file of files) {
      if (file === APP_SOURCE) {
        continue;
      }

      for (const specifier of loadedBy(
        stripComments(fs.readFileSync(file, "utf8")),
      )) {
        if (
          specifier.startsWith(".") &&
          surfaces.has(
            path.resolve(path.dirname(file), specifier).replace(/\.tsx?$/, ""),
          )
        ) {
          loaders.push(
            `${path.relative(DASHBOARD_SRC, file)} loads ${specifier}`,
          );
        }
      }
    }

    expect(loaders).toEqual([]);
  });

  test("the reading of a module's loads tells a type's from the module's", () => {
    expect(
      loadedBy(
        [
          'import type AskAiPanel from "./AskAiPanel";',
          'import { LazyLibrary } from "Common/UI/Utils/LazyLibrary";',
          'type Panel = typeof import("./AskAiPanel").default;',
          'const load = () => import("./AskAiPanel");',
          'export { default } from "./DashboardCommandPalette";',
          'import Palette, {\n  ComponentProps,\n} from "./DashboardCommandPalette";',
        ].join("\n"),
      ),
    ).toEqual([
      "Common/UI/Utils/LazyLibrary",
      "./DashboardCommandPalette",
      "./DashboardCommandPalette",
      "./AskAiPanel",
    ]);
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

describe("an area's words in a language (loadLocaleArea)", () => {
  test("are nothing in English, nor in a language the Dashboard is not written in", async () => {
    await expect(
      loadLocaleArea("en", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
    await expect(
      loadLocaleArea("xx", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
    await expect(
      loadLocaleArea("../../package", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
  });

  test("are nothing more than the language where it loads whole, as here and in a development build", async () => {
    await expect(
      loadLocaleArea("de", "./Routes/LogsRoutes"),
    ).resolves.toBeUndefined();
  });
});
