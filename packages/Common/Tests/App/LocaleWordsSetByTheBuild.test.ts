import { afterAll, describe, expect, jest, test } from "@jest/globals";
import type { i18n as I18nInstance } from "i18next";
import path from "path";

/*
 * #12409: A LANGUAGE'S WORDS ARE SET AS IT SETS A LINE, ONCE, BY THE BUILD.
 *
 * The Dashboard and the Admin Dashboard draw each language's words with a
 * no-break space where a line may not break (Common/Types/NoBreakSpaces).
 * Their i18n modules set every word as i18next loaded the language, on the
 * main thread of every reader's browser before the first render: 35 to 70
 * ms of a server's core for each of the Dashboard's language cores, and
 * again for each area's words. Their builds set them now, once
 * (Common/UI/esbuild-locales.js, setsNoBreakSpaces), and a language's chunk
 * says so (noBreakSpacesSet).
 *
 * Each i18n module hands i18next such words as they came, and still sets a
 * language whose chunk does not say so: a test's import of the locale file.
 * Here each loads French through its real i18n module, its loader handing
 * it words with a plain space before a colon, which French sets apart with
 * a no-break space: as they came when the chunk says the build set them,
 * set when it does not. The Dashboard's areas too (Utils/LocaleAreas.ts).
 */

const FEATURE_SETS: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
);

// Sentences no locale holds, worded as a chunk would hand them.
const KEY: string = "Words the build set apart:";
const WRITTEN: string = "Mots que le build a posés :";
const SET: string = "Mots que le build a posés :";

const AREA: string = "./Routes/LogsRoutes";
const AREA_KEY: string = "Words an area sets apart:";
const AREA_WRITTEN: string = "Mots d'un domaine :";
const AREA_SET: string = "Mots d'un domaine :";

interface LoadedLocale {
  resource: Record<string, unknown>;
  noBreakSpacesSet: boolean;
}

interface FrenchPage {
  i18n: I18nInstance;
  // What the loader was asked for: a language, or a language and an area.
  loaded: Array<string>;
  // Each language's words as the loader handed them, in order.
  handed: Array<Record<string, unknown>>;
  // Opens an area of the Dashboard, as App.tsx does (withLocaleArea).
  openArea: (area: string) => Promise<void>;
}

const setBrowserLanguages: (languages: Array<string>) => void = (
  languages: Array<string>,
): void => {
  Object.defineProperty(window.navigator, "languages", {
    configurable: true,
    get: (): Array<string> => {
      return languages;
    },
  });
};

/*
 * The frontend's real i18n module's instance, in French, its loader handing
 * it WRITTEN (and AREA_WRITTEN for an area), from a chunk that says the
 * build set them, or does not.
 */
async function loadFrenchFrom(
  frontend: string,
  noBreakSpacesSet: boolean,
): Promise<FrenchPage> {
  const utils: string = path.join(FEATURE_SETS, frontend, "src", "Utils");
  const loaderModule: string = path.join(utils, "I18nLocaleLoader");
  const loaded: Array<string> = [];
  const handed: Array<Record<string, unknown>> = [];

  window.localStorage.clear();
  setBrowserLanguages(["fr-FR", "fr"]);

  let i18n: I18nInstance | null = null;
  let openArea: FrenchPage["openArea"] = async (): Promise<void> => {
    throw new Error(`The ${frontend} loads no area's words.`);
  };

  jest.isolateModules(() => {
    jest.doMock(loaderModule, () => {
      return {
        ...(jest.requireActual(loaderModule) as Record<string, unknown>),
        loadLocale: async (code: string): Promise<LoadedLocale> => {
          const resource: Record<string, unknown> = { [KEY]: WRITTEN };

          loaded.push(code);
          handed.push(resource);

          return { resource, noBreakSpacesSet };
        },
        loadLocaleArea: async (
          code: string,
          area: string,
        ): Promise<LoadedLocale> => {
          loaded.push(`${code} ${area}`);

          return { resource: { [AREA_KEY]: AREA_WRITTEN }, noBreakSpacesSet };
        },
      };
    });

    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    require(path.join(utils, "i18n"));
    const i18next: {
      default?: I18nInstance;
    } & I18nInstance = require("i18next");

    if (frontend === "Dashboard") {
      // The module i18n.ts handed its area loader, in this registry.
      const areas: {
        withLocaleArea: <T>(area: string, load: () => Promise<T>) => Promise<T>;
      } = require(path.join(utils, "LocaleAreas"));

      openArea = async (area: string): Promise<void> => {
        await areas.withLocaleArea(area, async (): Promise<string> => {
          return "the area's code";
        });
      };
    }
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

    i18n = i18next.default || i18next;
  });

  jest.dontMock(loaderModule);

  const instance: I18nInstance = i18n!;

  if (!instance.isInitialized) {
    await new Promise<void>((resolve: () => void) => {
      instance.on("initialized", () => {
        resolve();
      });
    });
  }

  if (instance.language !== "fr") {
    await instance.changeLanguage("fr");
  }

  return { i18n: instance, loaded, handed, openArea };
}

const drawn: (i18n: I18nInstance, key: string) => string = (
  i18n: I18nInstance,
  key: string,
): string => {
  return String(
    i18n.t(key, {
      keySeparator: false,
      nsSeparator: false,
      defaultValue: key,
    }),
  );
};

describe.each(["Dashboard", "AdminDashboard"])(
  "the %s's i18n module",
  (frontend: string) => {
    afterAll(() => {
      setBrowserLanguages(["en-US"]);
      window.localStorage.clear();
    });

    test("hands i18next a language the build set as it came", async () => {
      const page: FrenchPage = await loadFrenchFrom(frontend, true);

      expect(page.i18n.language).toBe("fr");
      expect(page.loaded).toEqual(["fr"]);
      expect(drawn(page.i18n, KEY)).toBe(WRITTEN);
    });

    test("sets a language the build did not: a test's import of the file", async () => {
      const page: FrenchPage = await loadFrenchFrom(frontend, false);

      expect(page.i18n.language).toBe("fr");
      expect(page.loaded).toEqual(["fr"]);
      expect(drawn(page.i18n, KEY)).toBe(SET);
    });

    /*
     * #12588: i18next copied the words a backend handed it, 18 to 32 ms
     * for a Dashboard language's core before the first render. They are
     * the language's bundle as the loader handed them now
     * (Common/UI/Utils/WordsKeptAsLoaded).
     */
    test("keeps a language the build set as the very words the loader handed, not a copy", async () => {
      const page: FrenchPage = await loadFrenchFrom(frontend, true);

      expect(page.handed).toHaveLength(1);
      expect(page.i18n.store.data["fr"]!["translation"]).toBe(page.handed[0]);
    });
  },
);

describe("the Dashboard's areas", () => {
  afterAll(() => {
    setBrowserLanguages(["en-US"]);
    window.localStorage.clear();
  });

  test("get the words the build set as they came", async () => {
    const page: FrenchPage = await loadFrenchFrom("Dashboard", true);

    expect(drawn(page.i18n, AREA_KEY)).toBe(AREA_KEY);

    await page.openArea(AREA);

    expect(page.loaded).toEqual(["fr", `fr ${AREA}`]);
    expect(drawn(page.i18n, AREA_KEY)).toBe(AREA_WRITTEN);
    expect(drawn(page.i18n, KEY)).toBe(WRITTEN);
  });

  test("join the core's words where the loader handed them, which stay the language's (#12588)", async () => {
    const page: FrenchPage = await loadFrenchFrom("Dashboard", true);

    await page.openArea(AREA);

    expect(page.i18n.store.data["fr"]!["translation"]).toBe(page.handed[0]);
    expect(page.handed[0]).toEqual({
      [KEY]: WRITTEN,
      [AREA_KEY]: AREA_WRITTEN,
    });
  });

  test("get words the build did not set, set", async () => {
    const page: FrenchPage = await loadFrenchFrom("Dashboard", false);

    await page.openArea(AREA);

    expect(page.loaded).toEqual(["fr", `fr ${AREA}`]);
    expect(drawn(page.i18n, AREA_KEY)).toBe(AREA_SET);
    expect(drawn(page.i18n, KEY)).toBe(SET);
  });
});
