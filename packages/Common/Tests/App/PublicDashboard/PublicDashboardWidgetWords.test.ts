// UX rule: Docs/ux/README.md#in-every-language
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { i18n as I18nInstance } from "i18next";
import { Mock } from "jest-mock";
import type { LoadedLocale } from "../../../../App/FeatureSet/Dashboard/src/Utils/I18nLocaleLoader";

/*
 * THE WIDGETS' WORDS ON A PUBLIC DASHBOARD (#22102).
 *
 * A public dashboard opened in its visitor's language, but only its frame
 * did: the toolbar, the sign-in pages, the error pages. The widgets are the
 * Dashboard's, their words are in the Dashboard's locale files, and the page
 * loaded none of them, so a list said "No incidents found" under a German
 * toolbar.
 *
 * The page's own code (PublicDashboard/src/Utils/WidgetWords.ts), over a
 * loader the test answers for: which languages it asks for and when, what
 * its i18next says before and after, and what a file that does not arrive
 * leaves behind. What the page's real build ships of each language is held
 * in Tests/UI/PublicDashboardWidgetLocales.test.ts.
 */

type LoadLocale = (language: string) => Promise<LoadedLocale>;

interface WidgetWordsModule {
  loadWidgetWords: (language: string) => Promise<void>;
  showPageInLanguage: (language: string) => Promise<void>;
}

const GERMAN: Record<string, unknown> = {
  "No incidents found": "Keine Vorfälle gefunden",
  "Full Screen": "Das sagt nicht das Dashboard",
  markdownCallouts: { note: "Hinweis" },
};

const JAPANESE: Record<string, unknown> = {
  "No incidents found": "インシデントが見つかりません",
};

const built: (resource: Record<string, unknown>) => LoadedLocale = (
  resource: Record<string, unknown>,
): LoadedLocale => {
  return { resource, noBreakSpacesSet: true };
};

let loadLocaleMock: Mock<LoadLocale>;
let page: { words: WidgetWordsModule; i18n: I18nInstance };

// The page's modules, loaded fresh, in the browser's language given.
const openPage: (browserLanguage: string) => void = (
  browserLanguage: string,
): void => {
  Object.defineProperty(window.navigator, "languages", {
    configurable: true,
    get: (): Array<string> => {
      return [browserLanguage];
    },
  });

  jest.isolateModules(() => {
    jest.doMock(
      "../../../../App/FeatureSet/Dashboard/src/Utils/I18nLocaleLoader",
      () => {
        return {
          ...(jest.requireActual(
            "../../../../App/FeatureSet/Dashboard/src/Utils/I18nLocaleLoader",
          ) as Record<string, unknown>),
          loadLocale: (language: string): Promise<LoadedLocale> => {
            return loadLocaleMock(language);
          },
        };
      },
    );

    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    require("../../../../App/FeatureSet/PublicDashboard/src/Utils/i18n");

    const i18next: {
      default?: I18nInstance;
    } & I18nInstance = require("i18next");

    page = {
      words: require("../../../../App/FeatureSet/PublicDashboard/src/Utils/WidgetWords"),
      i18n: i18next.default || i18next,
    };
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });
};

const says: (key: string) => string = (key: string): string => {
  return page.i18n.t(key);
};

beforeEach(() => {
  window.localStorage.clear();
  loadLocaleMock = jest.fn<LoadLocale>();
  loadLocaleMock.mockImplementation((language: string) => {
    return Promise.resolve(built(language === "ja" ? JAPANESE : GERMAN));
  });
});

afterEach(() => {
  document.documentElement.setAttribute("lang", "en");
  document.documentElement.removeAttribute("dir");
});

describe("loadWidgetWords", () => {
  test("adds the widgets' words to the page's, and leaves the page's own", async () => {
    openPage("de-DE");
    expect(says("No incidents found")).toBe("No incidents found");

    await page.words.loadWidgetWords("de");

    expect(says("No incidents found")).toBe("Keine Vorfälle gefunden");
    // The toolbar's word, from the page's own locale file.
    expect(says("Full Screen")).toBe("Vollbild");
    // Nested in the Dashboard's file; code names it by its path.
    expect(says("markdownCallouts.note")).toBe("Hinweis");
  });

  test("asks for a language once, however often it is wanted", async () => {
    openPage("de-DE");

    await Promise.all([
      page.words.loadWidgetWords("de"),
      page.words.loadWidgetWords("de"),
    ]);
    await page.words.loadWidgetWords("de");

    expect(loadLocaleMock.mock.calls).toEqual([["de"]]);
  });

  test("asks for nothing in English: each word is its own key", async () => {
    openPage("en-US");

    await page.words.loadWidgetWords("en");

    expect(loadLocaleMock).not.toHaveBeenCalled();
    expect(says("No incidents found")).toBe("No incidents found");
  });

  test("a file that does not arrive leaves the widgets in English, and is asked for again", async () => {
    openPage("de-DE");
    loadLocaleMock.mockRejectedValueOnce(new Error("Failed to fetch"));

    // The board waits for this: it resolves, so the board is drawn.
    await expect(page.words.loadWidgetWords("de")).resolves.toBeUndefined();
    expect(says("No incidents found")).toBe("No incidents found");
    expect(says("Full Screen")).toBe("Vollbild");

    await page.words.loadWidgetWords("de");

    expect(loadLocaleMock).toHaveBeenCalledTimes(2);
    expect(says("No incidents found")).toBe("Keine Vorfälle gefunden");
  });

  test("sets a language's words as the language sets a line, where the build did not", async () => {
    openPage("fr-FR");
    loadLocaleMock.mockResolvedValue({
      resource: { "No data?": "Aucune donnée ?" },
      noBreakSpacesSet: false,
    });

    await page.words.loadWidgetWords("fr");

    // French's question mark stays with its word, across a narrow no-break space.
    expect(says("No data?")).toMatch(/^Aucune donnée[\u00A0\u202F]\?$/);
  });
});

describe("showPageInLanguage", () => {
  test("the widgets' words first, then the whole page at once", async () => {
    openPage("en-US");

    let arrive: () => void = (): void => {
      throw new Error("The words were never asked for.");
    };

    loadLocaleMock.mockImplementation(() => {
      return new Promise<LoadedLocale>(
        (resolve: (loaded: LoadedLocale) => void) => {
          arrive = (): void => {
            resolve(built(GERMAN));
          };
        },
      );
    });

    const shown: Promise<void> = page.words.showPageInLanguage("de");

    // Not yet: a German toolbar over English widgets is what this mends.
    expect(says("Full Screen")).toBe("Full Screen");
    expect(document.documentElement.lang).toBe("en");

    arrive();
    await shown;

    expect(says("Full Screen")).toBe("Vollbild");
    expect(says("No incidents found")).toBe("Keine Vorfälle gefunden");
    expect(document.documentElement.lang).toBe("de");
  });

  test("the last pick wins, whichever words arrive last", async () => {
    openPage("en-US");

    const arrivals: Record<string, () => void> = {};

    loadLocaleMock.mockImplementation((language: string) => {
      return new Promise<LoadedLocale>(
        (resolve: (loaded: LoadedLocale) => void) => {
          arrivals[language] = (): void => {
            resolve(built(language === "ja" ? JAPANESE : GERMAN));
          };
        },
      );
    });

    const first: Promise<void> = page.words.showPageInLanguage("de");
    const second: Promise<void> = page.words.showPageInLanguage("ja");

    arrivals["ja"]!();
    await second;
    arrivals["de"]!();
    await first;

    expect(page.i18n.language).toBe("ja");
    expect(says("No incidents found")).toBe("インシデントが見つかりません");
  });

  test("switches the page though the widgets' words did not arrive", async () => {
    openPage("en-US");
    loadLocaleMock.mockRejectedValue(new Error("Failed to fetch"));

    await page.words.showPageInLanguage("de");

    expect(says("Full Screen")).toBe("Vollbild");
    expect(says("No incidents found")).toBe("No incidents found");
  });

  test("back to English at once, with nothing to load", async () => {
    openPage("de-DE");
    await page.words.loadWidgetWords("de");
    await page.words.showPageInLanguage("en");

    expect(loadLocaleMock.mock.calls).toEqual([["de"]]);
    expect(says("No incidents found")).toBe("No incidents found");
    expect(says("Full Screen")).toBe("Full Screen");
  });
});
