import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import {
  getVisitorLanguage,
  toSupportedLanguage,
} from "../../Types/ReaderLanguage";
import { setCodeApartInSentence } from "../../Types/CodeInSentence";
import { withNoBreakSpacesInLocale } from "../../Types/NoBreakSpaces";
import {
  CODE_READS_AS_WRITTEN_POST_PROCESSOR,
  codeReadsAsWrittenPostProcessor,
  leaveIsolatesOutOfCopiedText,
  setCodeApartWith,
} from "./CodeReadsAsWritten";
import { followLanguageForDates } from "./DateDisplayLanguage";
import { followLanguageForPage } from "./PageLanguage";

/*
 * THE LANGUAGE A PAGE'S VISITOR READS.
 *
 * A public dashboard speaks the language its visitor picked in the
 * toolbar's language menu, which their browser remembers under the key the
 * page names (storageKey). A visitor who picked none reads the first of
 * their browser's languages the page has words for (navigator.languages),
 * else English.
 *
 * The page's own words are in locale files of its own, as every frontend's
 * are. The Dashboard's widgets on it have theirs in the Dashboard's, which
 * the page loads with the board (addVisitorWords, #22102). So the page
 * follows its language as a whole, as every translated frontend does: its
 * dates and numbers, <html lang>, and <html dir>, so a Persian dashboard
 * reads right to left.
 */

/*
 * Which supported language a browser's language tag stands for, and the
 * first of a browser's languages a page has words for: in
 * Common/Types/ReaderLanguage, which the server reads tags with too.
 */
export { getVisitorLanguage, toSupportedLanguage };

export const getBrowserLanguages: () => ReadonlyArray<string> =
  (): ReadonlyArray<string> => {
    if (typeof navigator === "undefined") {
      return [];
    }

    if (Array.isArray(navigator.languages) && navigator.languages.length > 0) {
      return navigator.languages;
    }

    return navigator.language ? [navigator.language] : [];
  };

export type VisitorLocales = Record<string, Record<string, string>>;

export interface StartVisitorTranslationOptions {
  /*
   * Optional localStorage key where an explicit visitor language pick is
   * remembered across reloads. When absent or unset, the browser's languages
   * decide.
   */
  storageKey?: string | undefined;
}

// The one namespace every word of the page is in: i18next's own default.
const NAMESPACE: string = "translation";

const getStoredVisitorLanguage: (
  storageKey: string | undefined,
  supportedLanguages: ReadonlyArray<string>,
) => string | null = (
  storageKey: string | undefined,
  supportedLanguages: ReadonlyArray<string>,
): string | null => {
  if (!storageKey || typeof window === "undefined") {
    return null;
  }

  try {
    const stored: string | null = window.localStorage?.getItem(storageKey);

    if (!stored) {
      return null;
    }

    return toSupportedLanguage(stored, supportedLanguages);
  } catch {
    return null;
  }
};

/*
 * Sets up the frontend's translation from its locale files, in the
 * visitor's language. Called once, before the first render.
 */
export const startVisitorTranslation: (
  locales: VisitorLocales,
  options?: StartVisitorTranslationOptions | undefined,
) => string = (
  locales: VisitorLocales,
  options?: StartVisitorTranslationOptions | undefined,
): string => {
  const supportedLanguages: Array<string> = Object.keys(locales);

  const language: string =
    getStoredVisitorLanguage(options?.storageKey, supportedLanguages) ||
    getVisitorLanguage(getBrowserLanguages(), supportedLanguages);

  const resources: Record<string, { translation: Record<string, string> }> = {};

  /*
   * Each language's words set as it sets a line: each number with its
   * unit, and French's marks with their words (Types/NoBreakSpaces).
   */
  for (const code of supportedLanguages) {
    resources[code] = {
      translation: withNoBreakSpacesInLocale({
        locale: locales[code] || {},
        language: code,
        english: locales["en"],
      }) as Record<string, string>,
    };
  }

  /*
   * Every language's words come bundled, so the rules that set the code in
   * the Arabic and Persian ones apart come bundled with them: there from
   * the first sentence (CodeReadsAsWritten).
   */
  setCodeApartWith(setCodeApartInSentence);

  // The dates and <html>, from the first render on and on every switch.
  followLanguageForDates(i18n);
  followLanguageForPage(i18n);

  void i18n
    .use(initReactI18next)
    .use(codeReadsAsWrittenPostProcessor)
    .init({
      // Code in an Arabic or Persian sentence drawn as it is written.
      postProcess: [CODE_READS_AS_WRITTEN_POST_PROCESSOR],
      lng: language,
      fallbackLng: "en",
      supportedLngs: supportedLanguages,
      resources: resources,
      keySeparator: false,
      nsSeparator: false,
      interpolation: {
        escapeValue: false,
      },
    });

  // Code copied from a sentence pastes without the marks that set it apart.
  leaveIsolatesOutOfCopiedText();

  return language;
};

export const getCurrentVisitorLanguage: () => string = (): string => {
  return i18n.resolvedLanguage || i18n.language || "en";
};

export const onVisitorLanguageChanged: (
  listener: (language: string) => void,
) => () => void = (listener: (language: string) => void): (() => void) => {
  i18n.on?.("languageChanged", listener);

  return (): void => {
    i18n.off?.("languageChanged", listener);
  };
};

/*
 * More words of one of the page's languages, loaded while it runs: the
 * widgets' (#22102). Where the page words a text itself, its own words
 * stay. What is on the page draws them from its next render, so they are
 * added before the page is drawn in the language, or switched to it.
 */
export const addVisitorWords: (
  language: string,
  words: Record<string, string>,
) => void = (language: string, words: Record<string, string>): void => {
  i18n.addResourceBundle(language, NAMESPACE, words, true, false);
};

export const changeVisitorLanguage: (code: string) => Promise<void> = async (
  code: string,
): Promise<void> => {
  if (typeof i18n.changeLanguage === "function") {
    await i18n.changeLanguage(code);
  }
};
