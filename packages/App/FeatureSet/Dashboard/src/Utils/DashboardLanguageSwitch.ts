import type { i18n as I18n } from "i18next";
import { loadLocaleAreasIn } from "./LocaleAreas";

/*
 * Shows the Dashboard in `language` - one of the codes it is written in -
 * with the i18next instance the component reads its words from
 * (react-i18next's useTranslation), so nothing here starts one of its own.
 *
 * Non-English locales are lazy chunks (Utils/i18n.ts), so the language's
 * bundle is loaded BEFORE the switch: otherwise every translated string
 * would briefly render as a raw key while the chunk downloads.
 * loadLanguages resolves at once for anything already loaded (English
 * included), and when the chunk cannot be fetched the switch still
 * happens: i18next then serves the English for the strings it misses.
 *
 * The same goes for the words of the areas opened so far, which a
 * production build ships apart from a language's core (#12408,
 * Utils/LocaleAreas.ts): the page on screen switches with all of its words.
 */
export const switchDashboardLanguage: (
  i18n: I18n,
  language: string,
) => Promise<void> = async (i18n: I18n, language: string): Promise<void> => {
  try {
    await i18n.loadLanguages(language);
  } catch {
    // Fall through to changeLanguage: the English fallback still applies.
  }

  try {
    await loadLocaleAreasIn(language);
  } catch {
    // Those areas read in English, as above.
  }

  await i18n.changeLanguage(language);
};

// The language the Dashboard is shown in now.
export const getDashboardLanguage: (i18n: I18n) => string = (
  i18n: I18n,
): string => {
  return i18n.resolvedLanguage || i18n.language || "en";
};

/*
 * Shows the Dashboard in a person's own language (Types/UserLanguage) when
 * they picked one it does not show yet; one who picked none ("") is left
 * in the language the page shows. Resolves whether it switched.
 */
export const followUserLanguage: (
  i18n: I18n,
  language: string,
) => Promise<boolean> = async (
  i18n: I18n,
  language: string,
): Promise<boolean> => {
  if (!language || language === getDashboardLanguage(i18n)) {
    return false;
  }

  await switchDashboardLanguage(i18n, language);

  return true;
};
