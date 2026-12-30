import { afterEach, describe, expect, test } from "@jest/globals";
import i18n from "i18next";
import { getDateDisplayLanguage } from "../../../Types/DateLanguage";
import { SUPPORTED_DASHBOARD_LANGUAGE_CODES } from "../../../Types/Dashboard/DashboardLanguage";
import {
  addVisitorWords,
  changeVisitorLanguage,
  getBrowserLanguages,
  getCurrentVisitorLanguage,
  getVisitorLanguage,
  startVisitorTranslation,
  toSupportedLanguage,
  VisitorLocales,
} from "../../../UI/Utils/VisitorLanguage";

/*
 * The language a page's visitor reads - a public dashboard's: the one they
 * picked in its toolbar, else the first of the browser's languages the page
 * has words for, as the browser lists them, and English otherwise. Mapped
 * the way every frontend maps a browser's language tag (its own
 * Utils/i18n's convertDetectedLanguage): Traditional and Simplified Chinese
 * from every tag a browser writes them with, and a regional variant to its
 * language.
 */

const ALL: ReadonlyArray<string> = SUPPORTED_DASHBOARD_LANGUAGE_CODES;

const setBrowserLanguages: (
  languages: Array<string> | undefined,
  language?: string,
) => void = (languages: Array<string> | undefined, language?: string): void => {
  Object.defineProperty(window.navigator, "languages", {
    configurable: true,
    get: (): Array<string> | undefined => {
      return languages;
    },
  });
  Object.defineProperty(window.navigator, "language", {
    configurable: true,
    get: (): string => {
      return language ?? languages?.[0] ?? "";
    },
  });
};

const STORAGE_KEY: string = "a-page-s-language";

const LOCALES: VisitorLocales = {
  en: { "You're offline": "You're offline" },
  de: { "You're offline": "Sie sind offline" },
  fa: { "You're offline": "شما آفلاین هستید" },
};

afterEach(() => {
  setBrowserLanguages(["en-US"]);
  window.localStorage.removeItem(STORAGE_KEY);
});

describe("toSupportedLanguage", () => {
  test.each<[string, string]>([
    ["de", "de"],
    ["de-AT", "de"],
    ["DE-ch", "de"],
    ["pt_BR", "pt"],
    ["fa-IR", "fa"],
    ["zh", "zh-CN"],
    ["zh-CN", "zh-CN"],
    ["zh-SG", "zh-CN"],
    ["zh-Hans-CN", "zh-CN"],
    ["zh_CN", "zh-CN"],
    ["zh-TW", "zh-TW"],
    ["zh-tw", "zh-TW"],
    ["zh-HK", "zh-TW"],
    ["zh-MO", "zh-TW"],
    ["zh-Hant", "zh-TW"],
    ["zh-Hant-HK", "zh-TW"],
    // Norwegian Bokmål and Nynorsk, as browsers name them, read Norwegian.
    ["nb-NO", "no"],
    ["nn-NO", "no"],
    ["nb", "no"],
  ])("%s is %s", (tag: string, language: string) => {
    expect(toSupportedLanguage(tag, ALL)).toBe(language);
  });

  test.each<[string | null | undefined]>([
    ["xx"],
    ["xx-YY"],
    [""],
    [null],
    [undefined],
  ])("%s is none of them", (tag: string | null | undefined) => {
    expect(toSupportedLanguage(tag, ALL)).toBe("");
  });

  test("only what the page has words for: Chinese is none when it has none", () => {
    expect(toSupportedLanguage("zh-TW", ["en", "de"])).toBe("");
    expect(toSupportedLanguage("zh", ["en", "de"])).toBe("");
    expect(toSupportedLanguage("de-AT", ["en", "de"])).toBe("de");
  });
});

describe("getVisitorLanguage", () => {
  test("the first of the browser's languages the page speaks", () => {
    expect(getVisitorLanguage(["xx-YY", "ko-KR", "de"], ALL)).toBe("ko");
  });

  test("English when it speaks none of them, or the browser lists none", () => {
    expect(getVisitorLanguage(["xx", "yy"], ALL)).toBe("en");
    expect(getVisitorLanguage([], ALL)).toBe("en");
  });
});

describe("getBrowserLanguages", () => {
  test("the browser's list, in its order", () => {
    setBrowserLanguages(["fr-CA", "en"]);

    expect(getBrowserLanguages()).toEqual(["fr-CA", "en"]);
  });

  test("its one language when it lists none", () => {
    setBrowserLanguages([], "ja-JP");

    expect(getBrowserLanguages()).toEqual(["ja-JP"]);
  });

  test("nothing when it says nothing", () => {
    setBrowserLanguages(undefined, "");

    expect(getBrowserLanguages()).toEqual([]);
  });
});

describe("startVisitorTranslation", () => {
  test("starts the page's translation in the visitor's language, with English to fall back on", async () => {
    setBrowserLanguages(["fa-IR", "en-US"]);

    const language: string = startVisitorTranslation({
      en: { "You're offline": "You're offline", Loading: "Loading" },
      fa: { "You're offline": "شما آفلاین هستید" },
    });

    expect(language).toBe("fa");

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    expect(i18n.language).toBe("fa");
    expect(i18n.t("You're offline")).toBe("شما آفلاین هستید");
    // A word it has no Persian for: English, never the key's path.
    expect(i18n.t("Loading")).toBe("Loading");
    // Keys are whole sentences: a dot or a colon in one is part of it.
    expect(i18n.t("Done. Next: reload")).toBe("Done. Next: reload");
  });

  /*
   * A public dashboard is on a wall or a customer's screen: what its visitor
   * picked decides, over what the browser is set to, and is there after a
   * reload (#22102).
   */
  test("the visitor's own pick, kept in their browser, before the browser's languages", () => {
    setBrowserLanguages(["fa-IR", "en-US"]);
    window.localStorage.setItem(STORAGE_KEY, "de");

    expect(startVisitorTranslation(LOCALES, { storageKey: STORAGE_KEY })).toBe(
      "de",
    );
    expect(getCurrentVisitorLanguage()).toBe("de");
  });

  test("a pick the page has no words for is no pick", () => {
    setBrowserLanguages(["fa-IR", "en-US"]);
    window.localStorage.setItem(STORAGE_KEY, "xx");

    expect(startVisitorTranslation(LOCALES, { storageKey: STORAGE_KEY })).toBe(
      "fa",
    );
  });
});

/*
 * The page is in its visitor's language as a whole (#22102): a board whose
 * words were German wrote its dates in English, and screen readers read
 * its German with English pronunciation.
 */
describe("the page follows its visitor's language", () => {
  const page: () => { lang: string; dir: string } = (): {
    lang: string;
    dir: string;
  } => {
    return {
      lang: document.documentElement.lang,
      dir: document.documentElement.dir,
    };
  };

  test("from the start: its dates, <html lang> and <html dir>", () => {
    setBrowserLanguages(["fa-IR"]);
    startVisitorTranslation(LOCALES);

    expect(page()).toEqual({ lang: "fa", dir: "rtl" });
    expect(getDateDisplayLanguage()).toBe("fa");
  });

  test("and at every switch, back from right to left too", async () => {
    setBrowserLanguages(["fa-IR"]);
    startVisitorTranslation(LOCALES);
    await changeVisitorLanguage("de");

    expect(page()).toEqual({ lang: "de", dir: "ltr" });
    expect(getDateDisplayLanguage()).toBe("de");

    await changeVisitorLanguage("fa");

    expect(page()).toEqual({ lang: "fa", dir: "rtl" });
  });
});

// The widgets' words, which load with the board (PublicDashboard's WidgetWords).
describe("addVisitorWords", () => {
  test("adds words to one language, and leaves the page's own as they are", async () => {
    setBrowserLanguages(["de-DE"]);
    startVisitorTranslation(LOCALES);

    expect(i18n.t("No incidents found")).toBe("No incidents found");

    addVisitorWords("de", {
      "No incidents found": "Keine Vorfälle gefunden",
      "You're offline": "Offline",
      "markdownCallouts.note": "Hinweis",
    });

    expect(i18n.t("No incidents found")).toBe("Keine Vorfälle gefunden");
    // The page words this one itself.
    expect(i18n.t("You're offline")).toBe("Sie sind offline");
    // A key with a dot is one key here, not a path.
    expect(i18n.t("markdownCallouts.note")).toBe("Hinweis");

    await changeVisitorLanguage("fa");

    expect(i18n.t("No incidents found")).toBe("No incidents found");
  });
});
