/*
 * The words of the Dashboard's widgets, as this page's build ships them
 * (#22102).
 *
 * This page draws the Dashboard's own widgets, and their words are in the
 * Dashboard's locale files (../Dashboard/src/Locales), which hold every
 * page of every product: 7 to 12 MB for each language. src/Utils/
 * WidgetWords.ts loads the visitor's language out of them, and the build
 * ships of each language only the words this page's own code spells: some
 * 50 KB of brotli, where the whole language would be 2 MB
 * (Common/UI/esbuild-locales.js, onlySpelled). So a widget that gains a
 * sentence has it here too, with nothing to add: its words are read from
 * the bundle.
 *
 * A module of its own, so the browser tests build the page's words as the
 * page's build does (packages/E2E).
 */
const path = require("path");
const {
  createRuntimeLocalesPlugin,
} = require("../../../Common/UI/esbuild-locales");

const DASHBOARD = path.join(__dirname, "..", "Dashboard");
const COMMON = path.join(__dirname, "..", "..", "..", "Common");

/*
 * What is in this page's bundle and says nothing a visitor reads, so its
 * words, and those of the code only it loads, stay out: with them a
 * language would be three times as long.
 */
const NEVER_DRAWN = [
  // A widget's settings, which only a board in edit mode opens.
  path.join(
    DASHBOARD,
    "src/Components/Dashboard/Canvas/ComponentSettingsModal.tsx",
  ),
  // A chart's Investigate, which a public dashboard does not have.
  path.join(DASHBOARD, "src/Components/Telemetry/InvestigationDrawer.tsx"),
  // The title and the description of each column, for forms and the API's docs.
  path.join(COMMON, "Models/DatabaseModels"),
  path.join(COMMON, "Models/AnalyticsModels"),
];

function createWidgetLocalesPlugin() {
  return createRuntimeLocalesPlugin({
    localesDirectory: path.join(DASHBOARD, "src/Locales"),
    fallbackLanguage: "en",
    sameAsEnglishFile: path.join(DASHBOARD, "i18n/SameAsEnglish.json"),
    progressDirectory: path.join(DASHBOARD, "i18n/Progress"),
    setsNoBreakSpaces: true,
    onlySpelled: { except: NEVER_DRAWN },
  });
}

module.exports = { NEVER_DRAWN, createWidgetLocalesPlugin };
