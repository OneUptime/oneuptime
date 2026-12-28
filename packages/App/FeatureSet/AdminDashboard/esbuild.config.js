const path = require("path");
const { createConfig, build, watch } = require("Common/UI/esbuild-config");
const {
  resolveEnterpriseBuild,
  describeEnterpriseBuild,
} = require("Common/UI/esbuild-enterprise");
const { createRuntimeLocalesPlugin } = require("Common/UI/esbuild-locales");

/*
 * "@oneuptime/ee-admin-dashboard" is ee/AdminDashboard/Index.tsx when this
 * build includes the Enterprise Edition and the Community stub otherwise;
 * ONEUPTIME_EDITION decides (see Common/UI/esbuild-enterprise.js).
 */
const enterprise = resolveEnterpriseBuild({
  frontendDir: __dirname,
  pluginSpecifier: "@oneuptime/ee-admin-dashboard",
  eeSubdir: "AdminDashboard",
  internalSpecifier: "@oneuptime/admin-dashboard",
});

console.log(describeEnterpriseBuild("AdminDashboard", enterprise));

const config = createConfig({
  serviceName: "AdminDashboard",
  publicPath: "/admin/dist/",
  additionalAlias: enterprise.alias,
  /*
   * The bundle gets only what a reader can tell apart, as the Dashboard's
   * does: en.json (in the entry chunk) without the keys that map to
   * themselves, and each lazily loaded locale (Utils/I18nLocaleLoader)
   * without the strings the English fallback shows anyway (#8146). The
   * same-as-English lists (i18n/Progress/<code>.json) mark the plural "_one"
   * forms a language words as English does on purpose: unmarked, such a form
   * reads as English left in the file, and Portuguese at 0, which it counts
   * as one, says English's "0 monitors" (Common/UI/esbuild-locales.js).
   * Each language's words ship set as the language sets a line, so the
   * reader's browser does not set them before the first render (#12409,
   * src/Utils/i18n.ts).
   */
  additionalPlugins: [
    createRuntimeLocalesPlugin({
      localesDirectory: path.join(__dirname, "src", "Locales"),
      fallbackLanguage: "en",
      progressDirectory: path.join(__dirname, "i18n", "Progress"),
      setsNoBreakSpaces: true,
    }),
  ],
});

/*
 * The Tailwind stylesheet the pages link, compiled with the bundle from
 * every class it holds (Common/UI/esbuild-tailwind.js), with the config in
 * tailwind.config.js.
 */
const options = {
  tailwind: {
    config: require("./tailwind.config.js"),
    views: [path.join(__dirname, "views")],
  },
};

if (process.argv.includes("--watch")) {
  watch(config, "AdminDashboard", options);
} else {
  build(config, "AdminDashboard", options);
}
