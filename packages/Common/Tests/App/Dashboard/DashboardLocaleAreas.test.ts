import { afterEach, describe, expect, test } from "@jest/globals";
import i18next, {
  BackendModule,
  i18n as I18n,
  ReadCallback,
  ResourceKey,
} from "i18next";
import {
  createLocaleAreaLoader,
  loadLocaleAreasIn,
  LocaleAreaLoader,
  LocaleAreaResource,
  setLocaleAreaLoader,
  withLocaleArea,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/LocaleAreas";
import { switchDashboardLanguage } from "../../../../App/FeatureSet/Dashboard/src/Utils/DashboardLanguageSwitch";

/*
 * A production build of the Dashboard ships each language but English in
 * parts (#12408): its core, which i18next's backend loads before the first
 * render, and the words only an area uses, which load with the area's code
 * (Utils/LocaleAreas.ts). Here with a real i18next, set up as Utils/i18n.ts
 * sets it up (a backend for the cores, partialBundledLanguages), and a
 * language's parts fetched from memory, each fetch recorded.
 */

const ENGLISH: Record<string, string> = {
  Home: "Home",
  "Logs page": "Logs page",
  "Traces page": "Traces page",
};

const CORES: Record<string, Record<string, string>> = {
  de: { Home: "Startseite" },
  fr: { Home: "Accueil" },
};

const AREAS: Record<string, Record<string, Record<string, string>>> = {
  de: {
    "./Routes/Logs": { "Logs page": "Protokollseite" },
    "./Routes/Traces": { "Traces page": "Ablaufverfolgung" },
  },
  fr: {
    "./Routes/Logs": { "Logs page": "Page des journaux" },
  },
};

interface Page {
  i18n: I18n;
  loader: LocaleAreaLoader;
  // Each fetch, in order: "core:de", "area:de:./Routes/Logs".
  fetched: Array<string>;
  // The area fetches ("de:./Routes/Logs") that fail the next time they are made.
  failNext: Set<string>;
}

async function openPage(
  language: string,
  unreachableCores: Array<string> = [],
): Promise<Page> {
  const fetched: Array<string> = [];
  const failNext: Set<string> = new Set();
  const backend: BackendModule = {
    type: "backend",
    init: (): void => {
      // The cores come from memory.
    },
    read: (lng: string, _namespace: string, callback: ReadCallback): void => {
      fetched.push(`core:${lng}`);

      if (unreachableCores.includes(lng) || !CORES[lng]) {
        callback(new Error(`${lng} cannot be fetched`), null);
        return;
      }

      callback(null, { ...CORES[lng] } as ResourceKey);
    },
  };
  const i18n: I18n = i18next.createInstance();

  await i18n.use(backend).init({
    resources: { en: { translation: ENGLISH } },
    partialBundledLanguages: true,
    fallbackLng: "en",
    lng: language,
    supportedLngs: ["en", "de", "fr"],
    load: "currentOnly",
    maxRetries: 0,
    interpolation: { escapeValue: false },
  });

  const loader: LocaleAreaLoader = createLocaleAreaLoader({
    i18n,
    isSplitLanguage: (lng: string): boolean => {
      return lng !== "en";
    },
    readArea: async (
      lng: string,
      area: string,
    ): Promise<LocaleAreaResource | undefined> => {
      fetched.push(`area:${lng}:${area}`);

      if (failNext.delete(`${lng}:${area}`)) {
        throw new Error(`${area} in ${lng} cannot be fetched`);
      }

      const words: Record<string, string> | undefined = AREAS[lng]?.[area];

      return words ? { ...words } : undefined;
    },
    // As the page keeps them: marked here with the language they were prepared for.
    prepare: (
      resource: LocaleAreaResource,
      lng: string,
    ): LocaleAreaResource => {
      const prepared: LocaleAreaResource = {};

      for (const [key, value] of Object.entries(resource)) {
        prepared[key] = `${value} [${lng}]`;
      }

      return prepared;
    },
  });

  return { i18n, loader, fetched, failNext };
}

function areaFetches(page: Page): Array<string> {
  return page.fetched.filter((fetch: string) => {
    return fetch.startsWith("area:");
  });
}

afterEach(() => {
  setLocaleAreaLoader(undefined);
});

describe("an area's words, loaded with its code", () => {
  test("show in the page's language once the area opens, as the page keeps them, beside the core", async () => {
    const page: Page = await openPage("de");

    expect(page.i18n.t("Logs page")).toBe("Logs page");

    await page.loader.loadArea("./Routes/Logs");

    expect(page.i18n.t("Logs page")).toBe("Protokollseite [de]");
    expect(page.i18n.t("Home")).toBe("Startseite");
    // An area not opened reads in English until it is.
    expect(page.i18n.t("Traces page")).toBe("Traces page");
    expect(page.fetched).toEqual(["core:de", "area:de:./Routes/Logs"]);
  });

  test("are fetched once in a language, however often the area opens", async () => {
    const page: Page = await openPage("de");

    await Promise.all([
      page.loader.loadArea("./Routes/Logs"),
      page.loader.loadArea("./Routes/Logs"),
    ]);
    await page.loader.loadArea("./Routes/Logs");

    expect(areaFetches(page)).toEqual(["area:de:./Routes/Logs"]);
  });

  test("are nothing to fetch in English, which the page holds whole", async () => {
    const page: Page = await openPage("en");

    await page.loader.loadArea("./Routes/Logs");

    expect(page.fetched).toEqual([]);
    expect(page.i18n.t("Logs page")).toBe("Logs page");
  });

  test("that cannot be fetched leave the area in English, and are fetched again the next time it opens", async () => {
    const page: Page = await openPage("de");

    setLocaleAreaLoader(page.loader);
    page.failNext.add("de:./Routes/Logs");

    await expect(
      withLocaleArea("./Routes/Logs", async (): Promise<string> => {
        return "the logs' code";
      }),
    ).resolves.toBe("the logs' code");
    expect(page.i18n.t("Logs page")).toBe("Logs page");

    await expect(
      withLocaleArea("./Routes/Logs", async (): Promise<string> => {
        return "the logs' code";
      }),
    ).resolves.toBe("the logs' code");
    expect(page.i18n.t("Logs page")).toBe("Protokollseite [de]");
    expect(areaFetches(page)).toEqual([
      "area:de:./Routes/Logs",
      "area:de:./Routes/Logs",
    ]);
  });

  test("are never added before the language's core: without it, the area reads in English with the rest", async () => {
    const page: Page = await openPage("en", ["fr"]);

    await page.loader.loadArea("./Routes/Logs");
    await page.loader.loadAreasIn("fr");

    /*
     * i18next takes a language it holds any words of as loaded
     * (partialBundledLanguages): a shard added first would keep the core
     * from ever loading.
     */
    expect(page.fetched).toEqual(["core:fr"]);
    expect(page.i18n.hasResourceBundle("fr", "translation")).toBe(false);
  });
});

describe("a language switch (switchDashboardLanguage)", () => {
  test("loads the core and the words of every area opened so far before the page switches, the core first", async () => {
    const page: Page = await openPage("en");

    setLocaleAreaLoader(page.loader);

    for (const area of ["./Routes/Logs", "./Routes/Traces"]) {
      await withLocaleArea(area, async (): Promise<string> => {
        return area;
      });
    }

    expect(page.fetched).toEqual([]);

    const drawn: Array<string> = [];

    page.i18n.on("languageChanged", (): void => {
      drawn.push(
        page.i18n.t("Home"),
        page.i18n.t("Logs page"),
        page.i18n.t("Traces page"),
      );
    });

    await switchDashboardLanguage(page.i18n, "de");

    expect(page.fetched).toEqual([
      "core:de",
      "area:de:./Routes/Logs",
      "area:de:./Routes/Traces",
    ]);
    expect(drawn).toEqual([
      "Startseite",
      "Protokollseite [de]",
      "Ablaufverfolgung [de]",
    ]);

    // And back to a language whose shards hold less: the rest reads in English.
    await switchDashboardLanguage(page.i18n, "fr");

    expect(drawn.slice(3)).toEqual([
      "Accueil",
      "Page des journaux [fr]",
      "Traces page",
    ]);
  });
});

describe("withLocaleArea", () => {
  test("resolves with the area's code once its words are in too", async () => {
    let release: () => void = (): void => {
      // Set below.
    };
    const words: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    let settled: boolean = false;

    setLocaleAreaLoader({
      loadArea: async (): Promise<void> => {
        await words;
      },
      loadAreasIn: async (): Promise<void> => {
        // Nothing opened.
      },
    });

    const opened: Promise<string> = withLocaleArea(
      "./Routes/Logs",
      async (): Promise<string> => {
        return "the logs' code";
      },
    ).then((code: string): string => {
      settled = true;
      return code;
    });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    expect(settled).toBe(false);

    release();

    await expect(opened).resolves.toBe("the logs' code");
  });

  test("rejects as the import alone did when the area's code cannot be fetched", async () => {
    const page: Page = await openPage("de");

    setLocaleAreaLoader(page.loader);

    await expect(
      withLocaleArea("./Routes/Logs", async (): Promise<string> => {
        throw new Error("Failed to fetch dynamically imported module");
      }),
    ).rejects.toThrow("Failed to fetch dynamically imported module");
  });

  test("is the area's code alone without a loader, as in a test that starts no i18next", async () => {
    setLocaleAreaLoader(undefined);

    await expect(
      withLocaleArea("./Routes/Logs", async (): Promise<number> => {
        return 42;
      }),
    ).resolves.toBe(42);
    await expect(loadLocaleAreasIn("de")).resolves.toBeUndefined();
  });
});
