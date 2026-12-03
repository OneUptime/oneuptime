const path = require("path");
const { createConfig, build, watch } = require("Common/UI/esbuild-config");
const {
  resolveEnterpriseBuild,
  describeEnterpriseBuild,
} = require("Common/UI/esbuild-enterprise");
const { createRuntimeLocalesPlugin } = require("Common/UI/esbuild-locales");

/*
 * "@oneuptime/ee-dashboard" is ee/Dashboard/Index.tsx when this build includes
 * the Enterprise Edition and the Community stub otherwise; ONEUPTIME_EDITION
 * decides (see Common/UI/esbuild-enterprise.js).
 */
const enterprise = resolveEnterpriseBuild({
  frontendDir: __dirname,
  pluginSpecifier: "@oneuptime/ee-dashboard",
  eeSubdir: "Dashboard",
  internalSpecifier: "@oneuptime/dashboard",
});

console.log(describeEnterpriseBuild("Dashboard", enterprise));

/*
 * The code that can hand a page a sentence as data - an API answer, a
 * state's default name, a monitor's message - which the page looks up
 * wherever it shows it: the server's, and the code it shares with the
 * page. Each sentence it spells loads with a language's core (#12408), so
 * a page shows it in the reader's language whichever area spells it. The
 * page's own code - this folder, Common/UI and ee/Dashboard - is read
 * from the bundle instead, which says which area spells what.
 */
const commonDirectory = path.dirname(require.resolve("Common/package.json"));
const enterpriseDirectory = enterprise.pluginEntry
  ? path.dirname(path.dirname(enterprise.pluginEntry))
  : null;
const dataSources = {
  directories: [
    path.join(__dirname, "..", ".."),
    commonDirectory,
    ...(enterpriseDirectory ? [enterpriseDirectory] : []),
  ],
  except: [
    __dirname,
    path.join(commonDirectory, "UI"),
    ...(enterprise.pluginEntry ? [path.dirname(enterprise.pluginEntry)] : []),
  ],
};

const config = createConfig({
  serviceName: "Dashboard",
  publicPath: "/dashboard/dist/",
  additionalAlias: enterprise.alias,
  /*
   * src/Locales holds every key, most of them English. The bundle gets only
   * what a reader can tell apart: en.json (in the entry chunk) without the
   * keys that map to themselves, and each lazily loaded locale without the
   * strings the English fallback shows anyway. The same-as-English lists
   * mark the "_one" forms a language words as English does on purpose, so
   * French reads "0 signal", not English's "0 signals".
   *
   * A production build ships each of those languages in parts (#12408):
   * what the first load can draw, loaded before the first render, and the
   * rest with the areas src/App.tsx loads lazily, each loading the words
   * its code spells with its code (withLocaleArea, src/Utils/LocaleAreas.ts;
   * Common/UI/esbuild-locale-areas.js). See src/Locales/README.md.
   *
   * Each language's words ship set as the language sets a line, so the
   * reader's browser does not set them before the first render (#12409,
   * src/Utils/i18n.ts).
   */
  additionalPlugins: [
    createRuntimeLocalesPlugin({
      localesDirectory: path.join(__dirname, "src", "Locales"),
      fallbackLanguage: "en",
      sameAsEnglishFile: path.join(__dirname, "i18n", "SameAsEnglish.json"),
      progressDirectory: path.join(__dirname, "i18n", "Progress"),
      areas: {
        importer: path.join(__dirname, "src", "App.tsx"),
        dataSources: dataSources,
      },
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
  watch(config, "Dashboard", options);
} else {
  build(config, "Dashboard", options);
}
