export interface DashboardLanguage {
  code: string;
  nativeName: string;
  englishName: string;
}

export const DEFAULT_DASHBOARD_LANGUAGE: string = "en";

/*
 * Where the browser keeps the language a person reads OneUptime in. The
 * Dashboard, the Admin Dashboard and the sign-in pages read the same key, so a
 * language picked in one is the others' too.
 */
export const DASHBOARD_LANGUAGE_STORAGE_KEY: string = "oneuptimeLang";

/*
 * Where a visitor's browser keeps the language they picked on a public
 * dashboard: one key for every public dashboard on an address, as for the
 * theme they picked (DashboardTheme.ts). Not the key above: on an address
 * they share, a customer's pick is not the language someone works in.
 */
export const PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY: string =
  "public-dashboard-language";

export const SUPPORTED_DASHBOARD_LANGUAGES: Array<DashboardLanguage> = [
  { code: "en", nativeName: "English", englishName: "English" },
  { code: "de", nativeName: "Deutsch", englishName: "German" },
  { code: "fr", nativeName: "Français", englishName: "French" },
  { code: "es", nativeName: "Español", englishName: "Spanish" },
  { code: "it", nativeName: "Italiano", englishName: "Italian" },
  { code: "pt", nativeName: "Português", englishName: "Portuguese" },
  { code: "nl", nativeName: "Nederlands", englishName: "Dutch" },
  { code: "da", nativeName: "Dansk", englishName: "Danish" },
  { code: "no", nativeName: "Norsk", englishName: "Norwegian" },
  { code: "sv", nativeName: "Svenska", englishName: "Swedish" },
  { code: "ru", nativeName: "Русский", englishName: "Russian" },
  { code: "ja", nativeName: "日本語", englishName: "Japanese" },
  { code: "ko", nativeName: "한국어", englishName: "Korean" },
  {
    code: "zh-CN",
    nativeName: "简体中文",
    englishName: "Chinese (Simplified)",
  },
  {
    code: "zh-TW",
    nativeName: "繁體中文",
    englishName: "Chinese (Traditional)",
  },
  { code: "hi", nativeName: "हिन्दी", englishName: "Hindi" },
  { code: "fa", nativeName: "فارسی", englishName: "Persian" },
  { code: "ar", nativeName: "العربية", englishName: "Arabic" },
];

export const SUPPORTED_DASHBOARD_LANGUAGE_CODES: Array<string> =
  SUPPORTED_DASHBOARD_LANGUAGES.map((language: DashboardLanguage) => {
    return language.code;
  });
