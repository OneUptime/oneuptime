import type { i18n as I18n } from "i18next";

/*
 * The words of the Dashboard's areas, loaded with their code (#12408).
 *
 * A production build ships each language but English in parts
 * (Common/UI/esbuild-locale-areas.js): its core, which Utils/i18n.ts loads
 * before the first render, and shards, the words only areas use. An area
 * is a module App.tsx loads lazily through withLocaleArea, named as App.tsx
 * imports it:
 *
 *   lazy(() => {
 *     return withLocaleArea("./Routes/LogsRoutes", () => {
 *       return import("./Routes/LogsRoutes");
 *     });
 *   });
 *
 * withLocaleArea loads the area's shards in the language the page shows
 * beside its code, and resolves when both are in, so the area's first frame
 * is in the reader's language. An import App.tsx makes without it, or names
 * otherwise than it imports, gets its words with the core instead: the
 * build reads which areas App.tsx names, and the core grows by theirs.
 *
 * A language switch (Utils/DashboardLanguageSwitch.ts) loads, before it
 * switches, the core and the shards of every area opened so far in the new
 * language (loadLocaleAreasIn). A language set some other way loads them
 * when it is set (Utils/i18n.ts), and they show from the next render.
 *
 * Free of side effects: Utils/i18n.ts hands withLocaleArea the loader
 * (setLocaleAreaLoader), so App.tsx imports this without starting i18next,
 * and a test without a loader gets the area's code alone.
 */

export type LocaleAreaResource = Record<string, unknown>;

export interface LocaleAreaLoader {
  // Loads an area's words in the language the page shows.
  loadArea: (area: string) => Promise<void>;
  // Loads the words of every area asked for so far, in a language.
  loadAreasIn: (language: string) => Promise<void>;
}

export interface LocaleAreaLoaderOptions {
  // The i18next instance the page reads its words from.
  i18n: I18n;
  // Whether a language has shards: any but English.
  isSplitLanguage: (language: string) => boolean;
  // An area's words in a language beyond its core, or undefined for none.
  readArea: (
    language: string,
    area: string,
  ) => Promise<LocaleAreaResource | undefined>;
  // The words as the page keeps them (no-break spaces, Utils/i18n.ts).
  prepare: (
    resource: LocaleAreaResource,
    language: string,
  ) => LocaleAreaResource;
}

const NAMESPACE: string = "translation";

export const createLocaleAreaLoader: (
  options: LocaleAreaLoaderOptions,
) => LocaleAreaLoader = (
  options: LocaleAreaLoaderOptions,
): LocaleAreaLoader => {
  const asked: Set<string> = new Set();
  // What each area's words in each language came to, while it loads or once it has.
  const loads: Map<string, Promise<void>> = new Map();

  const loadAreaIn: (language: string, area: string) => Promise<void> = (
    language: string,
    area: string,
  ): Promise<void> => {
    if (!language || !options.isSplitLanguage(language)) {
      return Promise.resolve();
    }

    const key: string = `${language}\u0000${area}`;
    const loading: Promise<void> | undefined = loads.get(key);

    if (loading) {
      return loading;
    }

    const load: Promise<void> = (async (): Promise<void> => {
      /*
       * The language's core first. i18next takes a language it holds any
       * words of as loaded (partialBundledLanguages), so a shard added
       * before the core would keep the core from ever loading.
       */
      await options.i18n.loadLanguages(language);

      if (!options.i18n.hasResourceBundle(language, NAMESPACE)) {
        // No core: the area reads in English with the rest, and is tried again.
        loads.delete(key);
        return;
      }

      const resource: LocaleAreaResource | undefined = await options.readArea(
        language,
        area,
      );

      if (resource && Object.keys(resource).length > 0) {
        options.i18n.addResourceBundle(
          language,
          NAMESPACE,
          options.prepare(resource, language),
          true,
          true,
        );
      }
    })();

    loads.set(key, load);

    // A failed load is tried again the next time it is asked for.
    load.catch((): void => {
      loads.delete(key);
    });

    return load;
  };

  return {
    loadArea: (area: string): Promise<void> => {
      asked.add(area);

      return loadAreaIn(options.i18n.language, area);
    },
    loadAreasIn: async (language: string): Promise<void> => {
      await Promise.all(
        Array.from(asked).map((area: string): Promise<void> => {
          return loadAreaIn(language, area);
        }),
      );
    },
  };
};

let currentLoader: LocaleAreaLoader | undefined = undefined;

// The loader withLocaleArea and loadLocaleAreasIn use: Utils/i18n.ts's.
export const setLocaleAreaLoader: (
  loader: LocaleAreaLoader | undefined,
) => void = (loader: LocaleAreaLoader | undefined): void => {
  currentLoader = loader;
};

/*
 * An area's code, once its words in the page's language are in too. Words
 * that cannot be fetched leave the area in English, as a language that
 * cannot be fetched leaves the page; code that cannot be fetched rejects,
 * as the import alone did.
 */
export const withLocaleArea: <T>(
  area: string,
  load: () => Promise<T>,
) => Promise<T> = <T>(area: string, load: () => Promise<T>): Promise<T> => {
  const words: Promise<void> = currentLoader
    ? currentLoader.loadArea(area).catch((): void => {
        // English, as above.
      })
    : Promise.resolve();

  return Promise.all([load(), words]).then(([module]: [T, void]): T => {
    return module;
  });
};

// The words of every area opened so far, in a language: before the page switches to it.
export const loadLocaleAreasIn: (language: string) => Promise<void> = (
  language: string,
): Promise<void> => {
  return currentLoader
    ? currentLoader.loadAreasIn(language)
    : Promise.resolve();
};
