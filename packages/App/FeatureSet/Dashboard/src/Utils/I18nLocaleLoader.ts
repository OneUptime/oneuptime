/*
 * Lazy loader for dashboard locale bundles.
 *
 * English is the fallback language and is bundled statically by Utils/i18n.ts;
 * every other supported locale is code-split by esbuild into its own chunk via
 * the template-literal dynamic import below (esbuild turns the
 * `../Locales/${...}.json` pattern into one lazy chunk per matching file), so
 * a user only ever downloads the one locale they actually use instead of all
 * seventeen (~11.8MB of the old entry chunk). Each chunk holds the locale's
 * translations, and the plural "_one" forms its language reads, which the
 * English bundle leaves out: the build leaves out the strings that read the
 * same as the English fallback (Common/UI/esbuild-locales.js).
 *
 * A production build ships each of those languages in parts (#12408): the
 * chunk holds its core - what the first load can draw - as its default
 * export, and hands out the rest by area (areaShards): the loaders of the
 * shards an area App.tsx loads lazily needs, each a chunk of its own
 * (Common/UI/esbuild-locale-areas.js). A development build, and a test,
 * load a language whole, with no areaShards.
 *
 * Kept free of React and side effects so App/Tests/Dashboard can import it
 * directly under the node test environment.
 */

import {
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "Common/Types/Dashboard/DashboardLanguage";

export type LocaleResource = Record<string, unknown>;

// A shard of a language, as its chunk exports it.
export interface LocaleShardModule {
  default?: LocaleResource;
}

export type LocaleShardLoader = () => Promise<LocaleShardModule>;

// A language's chunk, as the build makes it.
export interface LocaleModule {
  default?: LocaleResource;
  areaShards?: Record<string, Array<LocaleShardLoader>>;
}

/*
 * A language can be lazy-loaded when it is a supported dashboard language
 * that is NOT the statically-bundled default (English). Everything else is
 * rejected — this is also what keeps the dynamic import path safe: only
 * codes from the allowlist ever reach the template literal, so no
 * user-influenced value (e.g. a crafted localStorage entry) can be turned
 * into an arbitrary module path.
 */
export const isLazyLoadableLanguageCode: (languageCode: string) => boolean = (
  languageCode: string,
): boolean => {
  return (
    languageCode !== DEFAULT_DASHBOARD_LANGUAGE &&
    SUPPORTED_DASHBOARD_LANGUAGE_CODES.includes(languageCode)
  );
};

const importLocaleModule: (
  languageCode: string,
) => Promise<LocaleModule> = async (
  languageCode: string,
): Promise<LocaleModule> => {
  if (!isLazyLoadableLanguageCode(languageCode)) {
    throw new Error(
      `Cannot lazy-load locale "${languageCode}": not a lazily-loaded dashboard language.`,
    );
  }

  /*
   * The import specifier deliberately keeps the "../Locales/" prefix and
   * the ".json" suffix as literals so esbuild can enumerate the candidate
   * files at build time and emit a chunk for each locale.
   */
  return (await import(`../Locales/${languageCode}.json`)) as LocaleModule;
};

export const loadLocaleResource: (
  languageCode: string,
) => Promise<LocaleResource> = async (
  languageCode: string,
): Promise<LocaleResource> => {
  const imported: LocaleModule = await importLocaleModule(languageCode);

  return imported.default || (imported as LocaleResource);
};

/*
 * The loaders of the shards a language's chunk hands an area: none for an
 * area it holds nothing more for, and none from a chunk without areaShards
 * - a language loaded whole, or a test's import of the locale file, whose
 * top-level keys read as exports (a key "areaShards" would hold words, not
 * loaders).
 */
export const getAreaShardLoaders: (
  imported: LocaleModule,
  area: string,
) => Array<LocaleShardLoader> = (
  imported: LocaleModule,
  area: string,
): Array<LocaleShardLoader> => {
  const table: unknown = imported.areaShards;

  if (
    typeof table !== "object" ||
    table === null ||
    !Object.prototype.hasOwnProperty.call(table, area)
  ) {
    return [];
  }

  const loaders: unknown = (table as Record<string, unknown>)[area];

  if (
    !Array.isArray(loaders) ||
    !loaders.every((loader: unknown): boolean => {
      return typeof loader === "function";
    })
  ) {
    return [];
  }

  return loaders as Array<LocaleShardLoader>;
};

/*
 * The words an area of the Dashboard needs in a language beyond the
 * language's core: its shards, together. Undefined when it needs none - in
 * English, or when the core holds them all.
 */
export const loadLocaleAreaResource: (
  languageCode: string,
  area: string,
) => Promise<LocaleResource | undefined> = async (
  languageCode: string,
  area: string,
): Promise<LocaleResource | undefined> => {
  if (!isLazyLoadableLanguageCode(languageCode)) {
    return undefined;
  }

  const loaders: Array<LocaleShardLoader> = getAreaShardLoaders(
    await importLocaleModule(languageCode),
    area,
  );

  if (loaders.length === 0) {
    return undefined;
  }

  const shards: Array<LocaleShardModule> = await Promise.all(
    loaders.map((load: LocaleShardLoader): Promise<LocaleShardModule> => {
      return load();
    }),
  );
  const resource: LocaleResource = {};

  for (const shard of shards) {
    Object.assign(resource, shard.default || {});
  }

  return resource;
};
