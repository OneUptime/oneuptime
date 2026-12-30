/*
 * The page's language, loaded as the Dashboard loads it (#8366).
 *
 * A fixture used to import every language it could draw a page in
 * (`import DE from ".../Locales/de.json"`), 6 to 9 MB of JSON each, so every
 * page load of every test parsed all of them, whatever language the page was
 * in. The Dashboard bundles English, its fallback, and loads one other
 * language, the reader's, as a chunk of its own (src/Utils/I18nLocaleLoader).
 * A fixture does the same: English is imported statically, and every other
 * language has a loader, an `import()` of a string literal, that only a page
 * drawn in that language calls:
 *
 *   const LOCALE_LOADERS = {
 *     de: () => import("../../../App/FeatureSet/Dashboard/src/Locales/de.json"),
 *   };
 *
 *   await i18next.use(initReactI18next).init({
 *     lng: language,
 *     fallbackLng: "en",
 *     resources: await localeResources({ language, english: EN, loaders: LOCALE_LOADERS }),
 *   });
 *
 * Keep each specifier a literal: esbuild makes a chunk of each file it can
 * read there, and Tests/Ops/E2EFixtureDateLanguage reads the locales a
 * fixture loads from its imports, these included. The fixture's server.js
 * builds them as the Dashboard does (FixtureLocalesBuild.js).
 *
 * The docs' screenshots are drawn in every language of the docs
 * (DocsScreens/README.md), many more than the suite of a fixture draws. A
 * loader for each would have every run of the suite build a chunk of each,
 * for pictures it does not draw, so the page fetches those languages from
 * its own server instead (`fetchFrom`, serveDashboardLocale in
 * FixtureLocalesBuild.js).
 *
 * CommonJS with no imports, so the page bundles it and Tests/Ops reads it.
 */

/*
 * What a loader's import() gives: the module, the locale its default export.
 * A locale that comes by itself may have a word "default" of its own: only
 * a module's default is a whole locale.
 */
function localeOf(loaded) {
  if (loaded && typeof loaded.default === "object") {
    return loaded.default;
  }

  return loaded;
}

/*
 * The loader of a language other than English, or null: a function the
 * fixture lists as its own, never one every object inherits, since the
 * language comes from the page's address ("constructor" or "__proto__"
 * finds none). Looked up in a Map of the loaders' own entries, never by
 * indexing the object with the name, as code scanning asks of a name a page
 * is given (js/unvalidated-dynamic-method-call).
 */
function loaderFor(loaders, language) {
  if (
    language === "en" ||
    typeof language !== "string" ||
    !loaders ||
    typeof loaders !== "object"
  ) {
    return null;
  }

  const loader = new Map(Object.entries(loaders)).get(language);

  return typeof loader === "function" ? loader : null;
}

// A language as the Dashboard names its locale files: "de", "zh-CN".
const LANGUAGE_NAME = /^[a-z]{2}(?:-[A-Z]{2})?$/;

/*
 * The language a page's address asks for (`?lang=`), or English for none
 * and for what is no language's name, so an address never names a file.
 */
function languageOf(requested) {
  return typeof requested === "string" && LANGUAGE_NAME.test(requested)
    ? requested
    : "en";
}

/*
 * A loader that fetches a language's locale from the fixture's own server,
 * or null for English and for a fixture that fetches none. A language the
 * Dashboard does not have fails there, rather than drawing English under
 * another language's name.
 */
function fetcherFor(fetchFrom, language) {
  if (!fetchFrom || language === "en" || languageOf(language) !== language) {
    return null;
  }

  return async () => {
    const response = await fetch(`${fetchFrom}${language}.json`);

    if (!response.ok) {
      throw new Error(`The ${language} locale could not be loaded.`);
    }

    return response.json();
  };
}

/*
 * i18next's resources for a page drawn in `language`: English (`english`,
 * or none, when the keys are the English) and, for another language the
 * fixture draws, that language alone, from its loader or, with `fetchFrom`,
 * from the fixture's server. A language with neither (English, or one the
 * fixture does not draw) loads nothing more.
 */
async function localeResources(options) {
  const { language, english, loaders, fetchFrom } = options || {};
  const resources = { en: { translation: english || {} } };
  const loader =
    loaderFor(loaders, language) || fetcherFor(fetchFrom, language);

  if (loader) {
    resources[language] = {
      translation: localeOf(await loader()),
    };
  }

  return resources;
}

/*
 * For a page that changes its language while it is open: loads the
 * language's words, once, into `i18n`, then switches to it.
 */
async function changeToLanguage(i18n, language, loaders) {
  const loader = loaderFor(loaders, language);

  if (loader && !i18n.hasResourceBundle(language, "translation")) {
    i18n.addResourceBundle(language, "translation", localeOf(await loader()));
  }

  await i18n.changeLanguage(language);
}

module.exports = {
  localeResources,
  changeToLanguage,
  languageOf,
};
