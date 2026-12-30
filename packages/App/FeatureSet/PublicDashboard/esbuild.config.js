const path = require("path");
const { createConfig, build, watch } = require("Common/UI/esbuild-config");
const { createWidgetLocalesPlugin } = require("./widget-locales");

const config = createConfig({
  serviceName: "PublicDashboard",
  publicPath: "/public-dashboard/dist/",
  // The widgets' words in each language, out of the Dashboard's locale files.
  additionalPlugins: [createWidgetLocalesPlugin()],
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
  watch(config, "PublicDashboard", options);
} else {
  build(config, "PublicDashboard", options);
}
