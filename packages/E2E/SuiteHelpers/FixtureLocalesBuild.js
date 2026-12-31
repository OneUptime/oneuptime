/*
 * The Dashboard's locales, built for an offline fixture as the Dashboard's
 * own build ships them (#8366).
 *
 * A fixture that imported a locale file whole bundled 6 to 9 MB of JSON for
 * each language, and every page load of every test parsed all of them,
 * whatever language the page was drawn in. NavigationSearch's bundle was 31
 * MB, 20 MB of it English, German and Arabic; with the suites' tracing on, a
 * test took three times as long as with it off, and on a loaded machine
 * tests ran past their timeout without failing an assertion (#7338).
 *
 * The Dashboard builds its locales with createRuntimeLocalesPlugin
 * (App/FeatureSet/Dashboard/esbuild.config.js): English, the fallback, in
 * the entry chunk without the keys that map to themselves, and each other
 * language a chunk of its own without the strings the English fallback
 * shows anyway. A fixture's server.js hands this plugin to createConfig, and
 * its page loads only its own language (FixtureLocales.js), so a fixture's
 * bundle no longer grows with every string the Dashboard adds.
 *
 * Node only: the fixture's page imports FixtureLocales.js, never this file.
 */
const fs = require("fs");
const path = require("path");
const {
  RUNTIME_LOCALES_PLUGIN_NAME,
  createRuntimeLocalesPlugin,
} = require("../../Common/UI/esbuild-locales.js");
const {
  planSpelledLocales,
} = require("../../Common/UI/esbuild-locale-areas.js");
const {
  createWidgetLocalesPlugin,
} = require("../../App/FeatureSet/PublicDashboard/widget-locales.js");

const DASHBOARD_DIRECTORY = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard",
);

// The public dashboard's page, as its own build enters it.
const PUBLIC_DASHBOARD_ENTRY = path.resolve(
  __dirname,
  "../../App/FeatureSet/PublicDashboard/src/Index.tsx",
);

// The options the Dashboard's own build passes (esbuild.config.js).
const DASHBOARD_LOCALES_OPTIONS = Object.freeze({
  localesDirectory: path.join(DASHBOARD_DIRECTORY, "src", "Locales"),
  fallbackLanguage: "en",
  sameAsEnglishFile: path.join(
    DASHBOARD_DIRECTORY,
    "i18n",
    "SameAsEnglish.json",
  ),
  progressDirectory: path.join(DASHBOARD_DIRECTORY, "i18n", "Progress"),
});

/*
 * The plugin for createConfig's additionalPlugins: every Dashboard locale
 * the fixture imports, statically (en.json) or with import() (the others),
 * is bundled as the Dashboard bundles it.
 */
function dashboardLocalesPlugin() {
  return createRuntimeLocalesPlugin({ ...DASHBOARD_LOCALES_OPTIONS });
}

// Where a page fetches a language from, and the language it names.
const LOCALE_ADDRESS = /^\/locales\/([a-z]{2}(?:-[A-Z]{2})?)\.json$/;

/*
 * Answers a request for `/locales/<language>.json` with the Dashboard's
 * locale file, or a 404 for a language it does not have, and says whether it
 * did: for a page that fetches the languages its suite never draws
 * (localeResources' `fetchFrom`, FixtureLocales.js).
 */
function serveDashboardLocale(pathname, response) {
  const address = LOCALE_ADDRESS.exec(pathname);

  if (!address) {
    return false;
  }

  const file = path.join(
    DASHBOARD_LOCALES_OPTIONS.localesDirectory,
    `${address[1]}.json`,
  );

  if (!fs.existsSync(file)) {
    response.writeHead(404).end();
    return true;
  }

  response.setHeader("Content-Type", "application/json");
  fs.createReadStream(file).pipe(response);
  return true;
}

/*
 * Builds a fixture of the public dashboard's page, whose widgets' words are
 * the Dashboard's too, with the words the page's own build ships (#22102,
 * App/FeatureSet/PublicDashboard/widget-locales.js): of each language only
 * the ones the page's code spells, read from a first build that writes
 * nothing. That one is of the page itself, not of the fixture, whose
 * answers spell words of their own: a word the page would lack in
 * production is missing here too. `config` is the fixture's; a locales
 * plugin it has gives way to the page's.
 */
async function buildPublicDashboard(config) {
  // Loaded here: Tests/Ops reads this file where Common's packages are not installed.
  const esbuild = require("../../Common/node_modules/esbuild");
  const page = {
    ...config,
    plugins: [
      ...(config.plugins || []).filter((plugin) => {
        return plugin.name !== RUNTIME_LOCALES_PLUGIN_NAME;
      }),
      createWidgetLocalesPlugin(),
    ],
  };

  await planSpelledLocales(esbuild, {
    ...page,
    entryPoints: [PUBLIC_DASHBOARD_ENTRY],
  });

  return esbuild.build(page);
}

module.exports = {
  DASHBOARD_LOCALES_OPTIONS,
  dashboardLocalesPlugin,
  serveDashboardLocale,
  buildPublicDashboard,
};
