import { describe, expect, test } from "@jest/globals";
import i18next, {
  BackendModule,
  i18n as I18nInstance,
  ReadCallback,
  ResourceKey,
  ResourceStore,
  Services,
} from "i18next";
import { keepWordsAsLoaded } from "../../../UI/Utils/WordsKeptAsLoaded";

/*
 * #12588: a language's words, kept as the backend loaded them.
 *
 * i18next copied every word a backend handed it (addResourceBundle's
 * `{ ...pack, ...resources }`): 18 to 32 ms for a Dashboard language's
 * core, on the main thread before the first render. The Dashboard's and
 * the Admin Dashboard's backends hand their words to keepWordsAsLoaded,
 * which makes them the language's bundle as they are, and hands i18next
 * nothing to copy. Here a real i18next loads through such a backend.
 */

const ENGLISH: Record<string, string> = { Save: "Save", Cancel: "Cancel" };

interface Page {
  i18n: I18nInstance;
  // Each object the backend loaded, in order.
  loaded: Array<Record<string, string>>;
}

// An i18next as the frontends start one: English bundled, the reader's language from the backend.
const start: (data: {
  language: string;
  words: (language: string) => Record<string, string>;
  fails?: boolean | undefined;
}) => Promise<Page> = async (data: {
  language: string;
  words: (language: string) => Record<string, string>;
  fails?: boolean | undefined;
}): Promise<Page> => {
  const loaded: Array<Record<string, string>> = [];
  let store: ResourceStore | undefined = undefined;
  const backend: BackendModule = {
    type: "backend",
    init: (services: Services): void => {
      store = services.resourceStore;
    },
    read: (
      language: string,
      namespace: string,
      callback: ReadCallback,
    ): void => {
      if (data.fails) {
        callback(new Error("The chunk could not be fetched."), null);
        return;
      }

      const words: Record<string, string> = data.words(language);

      loaded.push(words);
      callback(
        null,
        keepWordsAsLoaded({
          store: store,
          language: language,
          namespace: namespace,
          words: words as ResourceKey,
        }),
      );
    },
  };
  const i18n: I18nInstance = i18next.createInstance();

  await i18n.use(backend).init({
    lng: data.language,
    resources: { en: { translation: ENGLISH } },
    partialBundledLanguages: true,
    fallbackLng: "en",
    supportedLngs: ["en", "de", "fr"],
    load: "currentOnly",
    // A failed language is tried once, at once.
    maxRetries: 0,
    interpolation: { escapeValue: false },
  });

  return { i18n: i18n, loaded: loaded };
};

const GERMAN: () => Record<string, string> = (): Record<string, string> => {
  return { Save: "Speichern", Cancel: "Abbrechen" };
};

describe("a language's words, loaded through keepWordsAsLoaded", () => {
  test("are the language's bundle as the backend loaded them, not a copy, and read as before", async () => {
    const page: Page = await start({ language: "de", words: GERMAN });

    expect(page.loaded).toHaveLength(1);
    expect(page.i18n.store.data["de"]!["translation"]).toBe(page.loaded[0]);
    expect(page.i18n.t("Save")).toBe("Speichern");
    expect(page.i18n.hasResourceBundle("de", "translation")).toBe(true);
    // English, which the page bundles, is as it was handed too.
    expect(page.i18n.store.data["en"]!["translation"]).toBe(ENGLISH);
  });

  test("take an area's words into themselves, which i18next merges in place", async () => {
    const page: Page = await start({ language: "de", words: GERMAN });

    page.i18n.addResourceBundle(
      "de",
      "translation",
      { "Logs page": "Protokollseite" },
      true,
      true,
    );

    expect(page.i18n.store.data["de"]!["translation"]).toBe(page.loaded[0]);
    expect(page.i18n.t("Logs page")).toBe("Protokollseite");
    expect(page.i18n.t("Cancel")).toBe("Abbrechen");
  });

  test("of a language switched to are its bundle as loaded, the first language's kept", async () => {
    const page: Page = await start({
      language: "de",
      words: (language: string): Record<string, string> => {
        return language === "fr"
          ? { Save: "Enregistrer", Cancel: "Annuler" }
          : GERMAN();
      },
    });

    await page.i18n.changeLanguage("fr");

    expect(page.loaded).toHaveLength(2);
    expect(page.i18n.store.data["fr"]!["translation"]).toBe(page.loaded[1]);
    expect(page.i18n.store.data["de"]!["translation"]).toBe(page.loaded[0]);
    expect(page.i18n.t("Save")).toBe("Enregistrer");
  });

  test("that come when the store already holds words of the language are handed to i18next to merge, so none is lost", async () => {
    const page: Page = await start({ language: "en", words: GERMAN });

    page.i18n.addResourceBundle("de", "translation", {
      "Added first": "Zuerst hinzugefügt",
    });

    // i18next takes a language it holds words of as loaded: a reload reads it.
    await page.i18n.reloadResources(["de"], ["translation"]);
    await page.i18n.changeLanguage("de");

    expect(page.loaded).toHaveLength(1);
    expect(page.i18n.t("Added first")).toBe("Zuerst hinzugefügt");
    expect(page.i18n.t("Save")).toBe("Speichern");
    expect(page.i18n.store.data["de"]!["translation"]).not.toBe(page.loaded[0]);
  });

  test("that cannot be loaded leave the page in English, as before", async () => {
    const page: Page = await start({
      language: "de",
      words: GERMAN,
      fails: true,
    });

    expect(page.i18n.t("Save")).toBe("Save");
    expect(page.i18n.hasResourceBundle("de", "translation")).toBe(false);
  });
});

// A store of no words: keepWordsAsLoaded reads and sets its data alone.
const emptyStore: () => ResourceStore = (): ResourceStore => {
  return { data: {} } as unknown as ResourceStore;
};

describe("keepWordsAsLoaded", () => {
  test("hands the words back where it has no store to keep them in, or they are not a bundle", () => {
    const words: Record<string, string> = GERMAN();

    expect(
      keepWordsAsLoaded({
        store: undefined,
        language: "de",
        namespace: "translation",
        words: words,
      }),
    ).toBe(words);

    const store: ResourceStore = emptyStore();

    expect(
      keepWordsAsLoaded({
        store: store,
        language: "de",
        namespace: "translation",
        words: "a string",
      }),
    ).toBe("a string");
    expect(store.data).toEqual({});
  });

  test("keeps the language's other namespaces where it sets one", () => {
    const store: ResourceStore = emptyStore();
    const other: Record<string, string> = { Help: "Hilfe" };
    const words: Record<string, string> = GERMAN();

    store.data["de"] = { help: other };

    expect(
      keepWordsAsLoaded({
        store: store,
        language: "de",
        namespace: "translation",
        words: words,
      }),
    ).toBeNull();
    expect(store.data["de"]!["help"]).toBe(other);
    expect(store.data["de"]!["translation"]).toBe(words);
  });
});
