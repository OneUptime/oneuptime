import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  isLazyLoadableLanguageCode,
  LoadedLocale,
  loadLocale,
  LocaleResource,
} from "../../FeatureSet/Dashboard/src/Utils/I18nLocaleLoader";
import {
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "Common/Types/Dashboard/DashboardLanguage";

/*
 * The dashboard used to bundle all seventeen locale JSONs into the eager entry
 * chunk — 11.8MB of the 12.4MB Index.js, 94.9% of it never read by any given
 * user. The fix keeps English (the fallback) static and code-splits every
 * other locale behind a dynamic import that i18next's lazy backend resolves
 * on demand.
 *
 * The App suite runs in a plain Node environment, so the i18next boot itself
 * cannot be exercised here. Instead this file does two things, in the style
 * of NetworkTopologyPanelLayering / AppShellWiring:
 *
 * 1. Source-pins the INTENT of the split with tolerant patterns (never exact
 *    byte strings): only en.json is imported statically anywhere in the
 *    dashboard, the loader goes through a template-literal dynamic import
 *    (which is what makes esbuild emit one chunk per locale), the first
 *    render is gated on i18next readiness, and the language switcher loads
 *    the target locale before switching to it.
 *
 * 2. Exercises the React-free loader module directly: the allowlist is what
 *    keeps the dynamic import path safe, and actually loading every
 *    supported locale proves each file still exists where the template
 *    literal points — a renamed Locales file would otherwise only fail at
 *    runtime in a user's browser.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

/*
 * Comments are stripped before matching: i18n.ts narrates the OLD
 * all-locales-static behaviour in prose, and assertions about the code must
 * read the code rather than the commentary describing what it replaced.
 */
function stripComments(raw: string): string {
  return raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function readDashboardCode(...relativeParts: Array<string>): string {
  return stripComments(
    fs.readFileSync(path.join(DASHBOARD_SRC, ...relativeParts), "utf8"),
  );
}

/*
 * Static import specifiers that point into a Locales directory. Dynamic
 * imports use a backtick template literal and deliberately do NOT match —
 * they are the mechanism that keeps locales OUT of the entry chunk.
 */
function staticLocaleImportSpecifiers(source: string): Array<string> {
  const pattern: RegExp = /import\s[^;]*?["']([^"']*Locales\/[^"']+)["']/g;
  const specifiers: Array<string> = [];
  let match: RegExpExecArray | null = pattern.exec(source);
  while (match !== null) {
    specifiers.push(match[1] as string);
    match = pattern.exec(source);
  }
  return specifiers;
}

function walkSourceFiles(dir: string): Array<string> {
  const collected: Array<string> = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const fullPath: string = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      collected.push(...walkSourceFiles(fullPath));
    } else if (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) {
      collected.push(fullPath);
    }
  }
  return collected;
}

const LAZY_LOCALE_CODES: Array<string> =
  SUPPORTED_DASHBOARD_LANGUAGE_CODES.filter((code: string): boolean => {
    return code !== DEFAULT_DASHBOARD_LANGUAGE;
  });

describe("dashboard locale bundling contract (source-pinned)", () => {
  test("i18n.ts statically imports the fallback locale and ONLY the fallback locale", () => {
    const i18nSource: string = readDashboardCode("Utils", "i18n.ts");
    const specifiers: Array<string> = staticLocaleImportSpecifiers(i18nSource);

    expect(specifiers).toHaveLength(1);
    expect(specifiers[0]).toMatch(
      new RegExp(`\\/${DEFAULT_DASHBOARD_LANGUAGE}\\.json$`),
    );
  });

  test("no other dashboard source file statically imports a locale bundle", () => {
    const files: Array<string> = walkSourceFiles(DASHBOARD_SRC);

    // The walk found the tree (guards against the directory moving).
    expect(files.length).toBeGreaterThan(100);

    for (const file of files) {
      if (path.basename(file) === "i18n.ts") {
        continue; // Covered (and constrained to en.json) above.
      }
      const source: string = stripComments(fs.readFileSync(file, "utf8"));
      const relative: string = path.relative(DASHBOARD_SRC, file);

      expect([relative, staticLocaleImportSpecifiers(source)]).toEqual([
        relative,
        [],
      ]);
    }
  });

  test("non-English locales are reached through a template-literal dynamic import, which is what makes esbuild emit one chunk per locale", () => {
    const loaderSource: string = readDashboardCode(
      "Utils",
      "I18nLocaleLoader.ts",
    );

    expect(loaderSource).toMatch(
      /import\(\s*`[^`]*Locales\/\$\{[^}]+\}\.json`\s*\)/,
    );
  });

  test("i18n.ts wires the lazy loader as a partial-bundle backend", () => {
    const i18nSource: string = readDashboardCode("Utils", "i18n.ts");

    expect(i18nSource).toMatch(/from\s+["']\.\/I18nLocaleLoader["']/);
    expect(i18nSource).toMatch(/partialBundledLanguages:\s*true/);
    expect(i18nSource).toMatch(/type:\s*["']backend["']/);
  });

  /*
   * The build ships every locale without the strings English already reads
   * the same (Common/UI/esbuild-locales.js). That is only safe while English
   * is the fallback and is bundled with the entry, so it is in memory
   * whatever language is loaded.
   */
  test("i18n.ts falls back to the statically bundled English", () => {
    const i18nSource: string = readDashboardCode("Utils", "i18n.ts");

    expect(i18nSource).toMatch(/fallbackLng:\s*DEFAULT_LANGUAGE\b/);
    expect(i18nSource).toMatch(
      /DEFAULT_LANGUAGE:\s*string\s*=\s*DEFAULT_DASHBOARD_LANGUAGE\b/,
    );
    expect(i18nSource).toMatch(
      /resources:\s*\{\s*en:\s*\{\s*translation:\s*en\s*\}\s*,?\s*\}/,
    );
    expect(DEFAULT_DASHBOARD_LANGUAGE).toBe("en");
  });

  test("the build ships src/Locales through the runtime-locales plugin, English as the fallback", () => {
    const buildConfig: string = stripComments(
      fs.readFileSync(
        path.join(DASHBOARD_SRC, "..", "esbuild.config.js"),
        "utf8",
      ),
    ).replace(/\s+/g, " ");

    expect(buildConfig).toContain('require("Common/UI/esbuild-locales")');
    /*
     * A production build ships each language in parts, by the areas
     * src/App.tsx loads lazily (#12408; LocaleAreasWiring.test.ts), and
     * every build ships its words set as it sets a line (#12409).
     */
    expect(buildConfig).toMatch(
      /additionalPlugins: \[ createRuntimeLocalesPlugin\(\{ localesDirectory: path\.join\(__dirname, "src", "Locales"\), fallbackLanguage: "en", sameAsEnglishFile: path\.join\(__dirname, "i18n", "SameAsEnglish\.json"\), progressDirectory: path\.join\(__dirname, "i18n", "Progress"\), areas: \{ importer: path\.join\(__dirname, "src", "App\.tsx"\), dataSources: dataSources, \}, setsNoBreakSpaces: true, \}\), \]/,
    );
    // The directory the plugin is pointed at is the one the loader imports.
    expect(fs.existsSync(path.join(DASHBOARD_SRC, "Locales", "en.json"))).toBe(
      true,
    );
    /*
     * The same-as-English lists it marks "_one" forms from are the ones the
     * translation tooling keeps (scripts/i18n/LocaleStatus.ts).
     */
    expect(
      fs.existsSync(
        path.join(DASHBOARD_SRC, "..", "i18n", "SameAsEnglish.json"),
      ),
    ).toBe(true);
    expect(
      fs.existsSync(
        path.join(DASHBOARD_SRC, "..", "i18n", "Progress", "fr.json"),
      ),
    ).toBe(true);
  });

  test("the first render waits for i18next readiness so a non-English boot never paints raw keys", () => {
    const indexSource: string = readDashboardCode("Index.tsx");

    // Index.tsx consumes the readiness promise the init exposes...
    expect(indexSource).toMatch(
      /import\s*\{[^}]*\bi18nReady\b[^}]*\}\s*from\s*["']\.\/Utils\/i18n["']/,
    );

    // ...chains on it...
    expect(indexSource).toMatch(/i18nReady\s*\.\s*(?:then|catch|finally)\s*\(/);

    /*
     * ...and root.render is no longer a top-level statement: it lives inside
     * the chained callback (any top-level call would sit at column 0 under
     * prettier), so the tree cannot mount before translations are decided.
     */
    expect(indexSource).toMatch(/root\.render\(/);
    expect(indexSource).not.toMatch(/^root\.render\(/m);
    expect(indexSource.indexOf("root.render(")).toBeGreaterThan(
      indexSource.indexOf("i18nReady"),
    );
  });

  /*
   * The language menu, User Profile's Language and the page's start (a
   * person's own language) all switch through switchDashboardLanguage
   * (Utils/DashboardLanguageSwitch.ts), so the load-then-switch order is
   * pinned there, and nothing else in the Dashboard changes the language.
   */
  test("the language switcher loads the target locale before switching to it", () => {
    const switchSource: string = readDashboardCode(
      "Utils",
      "DashboardLanguageSwitch.ts",
    );

    // The load is awaited — a fire-and-forget load would still flash keys.
    expect(switchSource).toMatch(/await\s+i18n\.loadLanguages\(/);

    const loadIndex: number = switchSource.indexOf("loadLanguages(");
    const changeIndex: number = switchSource.indexOf("changeLanguage(");

    expect(loadIndex).toBeGreaterThanOrEqual(0);
    expect(changeIndex).toBeGreaterThan(loadIndex);

    // The language menu switches through it...
    expect(
      readDashboardCode(
        "Components",
        "LanguageSwitcher",
        "LanguageSwitcher.tsx",
      ),
    ).toMatch(/await\s+switchDashboardLanguage\(\s*i18n\s*,/);

    // ...and no other source changes the language without the load first.
    expect(
      walkSourceFiles(DASHBOARD_SRC)
        .filter((file: string): boolean => {
          return stripComments(fs.readFileSync(file, "utf8")).includes(
            "changeLanguage(",
          );
        })
        .map((file: string): string => {
          return path.relative(DASHBOARD_SRC, file);
        }),
    ).toEqual([path.join("Utils", "DashboardLanguageSwitch.ts")]);
  });
});

describe("I18nLocaleLoader", () => {
  test("accepts exactly the supported non-English language codes", () => {
    // The supported list still has lazily-loaded members at all.
    expect(LAZY_LOCALE_CODES.length).toBeGreaterThan(0);

    for (const code of LAZY_LOCALE_CODES) {
      expect([code, isLazyLoadableLanguageCode(code)]).toEqual([code, true]);
    }

    // English ships statically; lazy-loading it would double-fetch it.
    expect(isLazyLoadableLanguageCode(DEFAULT_DASHBOARD_LANGUAGE)).toBe(false);
  });

  test("rejects unknown, legacy, and path-shaped codes before they reach the import", () => {
    const rejected: Array<string> = [
      "",
      "xx",
      // Legacy "zh" is remapped to "zh-CN" by detection BEFORE the loader.
      "zh",
      // Codes are case-sensitive, exactly as stored/served.
      "EN",
      "De",
      // Nothing file- or path-shaped may ever reach the template literal.
      "de.json",
      "../Locales/en",
      "..",
      "de/../../secrets",
    ];

    for (const code of rejected) {
      expect([code, isLazyLoadableLanguageCode(code)]).toEqual([code, false]);
    }
  });

  test("every supported non-English locale actually loads from where the template literal points", async () => {
    const enResource: LocaleResource = JSON.parse(
      fs.readFileSync(path.join(DASHBOARD_SRC, "Locales", "en.json"), "utf8"),
    ) as LocaleResource;
    const enKeys: Array<string> = Object.keys(enResource);

    for (const code of LAZY_LOCALE_CODES) {
      const loaded: LoadedLocale = await loadLocale(code);
      const resource: LocaleResource = loaded.resource;
      const keys: Array<string> = Object.keys(resource);

      /*
       * The file itself, as a test imports it: no build set its words, so
       * the page sets them (#12409).
       */
      expect([code, loaded.noBreakSpacesSet]).toEqual([code, false]);

      // A non-empty bundle...
      expect([code, keys.length > 0]).toEqual([code, true]);

      /*
       * ...with the same top-level shape family as English: a locale whose
       * sections share nothing with the fallback would translate nothing.
       */
      const sharedWithEnglish: Array<string> = keys.filter(
        (key: string): boolean => {
          return enKeys.includes(key);
        },
      );
      expect([code, sharedWithEnglish.length > 0]).toEqual([code, true]);
    }
  });

  test("refuses to load English or unknown codes", async () => {
    await expect(loadLocale(DEFAULT_DASHBOARD_LANGUAGE)).rejects.toThrow(
      DEFAULT_DASHBOARD_LANGUAGE,
    );
    await expect(loadLocale("xx")).rejects.toThrow("xx");
    await expect(loadLocale("../Locales/en")).rejects.toThrow();
  });
});
