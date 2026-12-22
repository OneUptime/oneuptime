import i18n, {
  BackendModule,
  ReadCallback,
  ResourceKey,
  ResourceStore,
  Services,
} from "i18next";
import LanguageDetector from "i18next-browser-languagedetector";
import { initReactI18next } from "react-i18next";
import { toDetectedLanguage } from "Common/Types/ReaderLanguage";
import { withNoBreakSpacesInLocale } from "Common/Types/NoBreakSpaces";

import {
  DASHBOARD_LANGUAGE_STORAGE_KEY,
  DashboardLanguage,
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGES,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "Common/Types/Dashboard/DashboardLanguage";

import {
  isLazyLoadableLanguageCode,
  LoadedLocale,
  loadLocale,
  loadLocaleArea,
  LocaleResource,
} from "./I18nLocaleLoader";
import {
  createLocaleAreaLoader,
  loadLocaleAreasIn,
  LocaleAreaResource,
  setLocaleAreaLoader,
} from "./LocaleAreas";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import { productNamePostProcessor } from "Common/UI/Utils/ProductNameTranslation";
import { keepWordsAsLoaded } from "Common/UI/Utils/WordsKeptAsLoaded";
import {
  codeReadsAsWrittenPostProcessor,
  getTranslationPostProcess,
  leaveIsolatesOutOfCopiedText,
  whenCodeCanBeSetApart,
} from "Common/UI/Utils/CodeReadsAsWritten";

/*
 * English is the ONLY locale bundled statically: it is the fallback language,
 * so it must be available synchronously from the very first render. Every
 * other locale is code-split into its own chunk and fetched on demand by the
 * lazy backend below — keeping ~11MB of unused translations out of the entry
 * bundle.
 *
 * What this import bundles is not the whole file: the build drops the keys
 * that map to themselves ("Save": "Save"), since every lookup passes the
 * English as its default, and the plural "_one" forms, which translatePlural
 * is handed by the code; it keeps the nested keys
 * (Common/UI/esbuild-locales.js). The lazy chunks likewise ship without the
 * strings English reads the same, which is why English must stay both the
 * fallback and in this bundle - and carry the "_one" forms their language
 * reads, since this bundle does not.
 */
import en from "../Locales/en.json";

export type SupportedLanguage = DashboardLanguage;

export const SUPPORTED_LANGUAGES: Array<SupportedLanguage> =
  SUPPORTED_DASHBOARD_LANGUAGES;

export const DEFAULT_LANGUAGE: string = DEFAULT_DASHBOARD_LANGUAGE;
export const LANGUAGE_STORAGE_KEY: string = DASHBOARD_LANGUAGE_STORAGE_KEY;

/*
 * Backward-compat: the language code "zh" was renamed to "zh-CN" when
 * Traditional Chinese ("zh-TW") was added. Rewrite any legacy stored value so
 * existing users keep their Simplified Chinese setting.
 */
if (
  typeof window !== "undefined" &&
  window.localStorage &&
  window.localStorage.getItem(LANGUAGE_STORAGE_KEY) === "zh"
) {
  window.localStorage.setItem(LANGUAGE_STORAGE_KEY, "zh-CN");
}

/*
 * A browser's language tag as the language this frontend shows: Chinese
 * in every form onto Simplified or Traditional Chinese, Norwegian Bokmal
 * and Nynorsk (nb, nn) onto Norwegian, a regional variant onto its
 * language (es-ES is es), else the tag as it came
 * (Common/Types/ReaderLanguage, shared with the server and the public
 * dashboards).
 */
const convertDetectedLanguage: (lng: string) => string = (
  lng: string,
): string => {
  if (!lng) {
    return lng;
  }

  return toDetectedLanguage(lng, SUPPORTED_DASHBOARD_LANGUAGE_CODES);
};

/*
 * Words as the page keeps them: each number with its unit, and French's
 * marks with their words (Common/Types/NoBreakSpaces), for a language's
 * core and for the shards of it an area loads (Utils/LocaleAreas.ts).
 *
 * The build sets them so, once (Common/UI/esbuild-locales.js, #12409): a
 * core took 35 to 70 ms of a server's core to set (a phone takes longer),
 * on the main thread before the first render, and a reader's browser no
 * longer spends it. Only words the build did not set are set here: a
 * test's import of the locale file.
 */
const wordsAsDrawn: (
  loaded: LoadedLocale,
  language: string,
) => LocaleResource = (
  loaded: LoadedLocale,
  language: string,
): LocaleResource => {
  if (loaded.noBreakSpacesSet) {
    return loaded.resource;
  }

  return withNoBreakSpacesInLocale({
    locale: loaded.resource,
    language,
    english: en,
  }) as LocaleResource;
};

/*
 * i18next backend that resolves a non-English language to its lazily-loaded
 * chunk (see I18nLocaleLoader). With `partialBundledLanguages: true` below,
 * i18next only calls this for languages missing from the static `resources`
 * map — i.e. never for English. A failed chunk fetch is reported back to
 * i18next (which retries, then gives up and serves the English fallback)
 * rather than thrown, so a flaky network can never take the app down.
 *
 * In a production build the chunk is the language's core: what the first
 * load can draw. The rest arrives with the areas that use it (below).
 *
 * The words become the language's bundle as they came, not a copy i18next
 * makes of them (Common/UI/Utils/WordsKeptAsLoaded, #12588): copying a core
 * took 18 to 32 ms before the first render.
 */
// The store i18next keeps its words in, which it hands the backend's init.
let wordsStore: ResourceStore | undefined = undefined;

const lazyLocaleBackend: BackendModule = {
  type: "backend",
  callbackApi: true,
  init: (services: Services): void => {
    wordsStore = services.resourceStore;
  },
  read: (language: string, namespace: string, callback: ReadCallback): void => {
    /*
     * An Arabic or Persian locale arrives with the rules that set the code
     * in its sentences apart, which no other language loads
     * (Common/UI/Utils/CodeReadsAsWritten).
     */
    Promise.all([loadLocale(language), whenCodeCanBeSetApart(language)])
      .then(([loaded]: [LoadedLocale, void]): void => {
        // Its words as the language sets a line (wordsAsDrawn), kept as they are.
        callback(
          null,
          keepWordsAsLoaded({
            store: wordsStore,
            language: language,
            namespace: namespace,
            words: wordsAsDrawn(loaded, language) as ResourceKey,
          }),
        );
      })
      .catch((error: unknown): void => {
        callback(error as Error, null);
      });
  },
};

/*
 * Initialization is asynchronous now that non-English locales are fetched on
 * demand: Index.tsx awaits this promise before the first render, so a user
 * whose detected language is (say) Japanese never sees raw translation keys.
 * For English — already in memory — this settles in a microtask. The promise
 * always settles: if a locale chunk cannot be fetched, i18next exhausts its
 * retries and initialization still completes with the English fallback.
 */
export const i18nReady: Promise<void> = i18n
  .use(LanguageDetector)
  .use(lazyLocaleBackend)
  .use(initReactI18next)
  .use(productNamePostProcessor)
  .use(codeReadsAsWrittenPostProcessor)
  .init({
    resources: {
      en: { translation: en },
    },
    /*
     * The installation's own name in every sentence, when it has one, and
     * code in an Arabic or Persian sentence drawn as it is written.
     */
    postProcess: getTranslationPostProcess(),
    partialBundledLanguages: true,
    fallbackLng: DEFAULT_LANGUAGE,
    supportedLngs: SUPPORTED_DASHBOARD_LANGUAGE_CODES,
    load: "currentOnly",
    interpolation: {
      escapeValue: false,
    },
    detection: {
      order: ["localStorage", "navigator", "htmlTag"],
      lookupLocalStorage: LANGUAGE_STORAGE_KEY,
      caches: ["localStorage"],
      convertDetectedLanguage,
    },
  })
  .then((): void => {
    // Resolve with void — callers only care about readiness, not `t`.
  });

/*
 * The words of the areas App.tsx loads lazily, loaded with their code
 * (withLocaleArea, Utils/LocaleAreas.ts): each area's shards, once the
 * language's core is in.
 */
setLocaleAreaLoader(
  createLocaleAreaLoader({
    i18n,
    isSplitLanguage: isLazyLoadableLanguageCode,
    readArea: async (
      language: string,
      area: string,
    ): Promise<LocaleAreaResource | undefined> => {
      const loaded: LoadedLocale | undefined = await loadLocaleArea(
        language,
        area,
      );

      return loaded ? wordsAsDrawn(loaded, language) : undefined;
    },
  }),
);

/*
 * A switch loads the areas opened so far in the new language before it
 * switches (Utils/DashboardLanguageSwitch.ts). A language set any other
 * way gets them here, once it is set, from the next render on.
 */
i18n.on("languageChanged", (language: string): void => {
  loadLocaleAreasIn(language).catch((): void => {
    // Those areas read in English, as a language that cannot be fetched does.
  });
});

// Dates, times and durations in the reader's language too.
followLanguageForDates(i18n);

/*
 * <html lang> and <html dir> follow the reader's language: a screen reader
 * reads the page in it, and a Persian page reads right to left.
 */
followLanguageForPage(i18n);

// Code copied from a sentence pastes without the marks that set it apart.
leaveIsolatesOutOfCopiedText();

export default i18n;
