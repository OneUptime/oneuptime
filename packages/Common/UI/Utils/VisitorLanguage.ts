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

/*
 * THE WORDS A PAGE'S VISITOR READS, IN THE BROWSER'S LANGUAGE.
 *
 * A public dashboard's visitor picks no language: there is no menu to pick
 * one from, and nothing remembers one. What the page has words for in their
 * language - a locale file of its own, as every frontend has - it says in
 * the first language of theirs it speaks, as the browser lists them
 * (navigator.languages), and everything else in English.
 *
 * Unlike a frontend whose every screen is translated, the page itself does
 * not follow: <html lang> and <html dir> stay as the server drew them, and
 * dates keep their English. A screen that speaks the visitor's language
 * says so itself (PageScreenCard's lang and dir), so a Persian one reads
 * right to left on a page laid out left to right.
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

export const changeVisitorLanguage: (code: string) => Promise<void> = async (
  code: string,
): Promise<void> => {
  if (typeof i18n.changeLanguage === "function") {
    await i18n.changeLanguage(code);
  }
};
