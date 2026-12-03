const path = require("path");
const { createConfig, build, watch } = require("Common/UI/esbuild-config");

const config = createConfig({
  serviceName: "StatusPage",
  publicPath: "/status-page/dist/",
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
  watch(config, "StatusPage", options);
} else {
  build(config, "StatusPage", options);
}
