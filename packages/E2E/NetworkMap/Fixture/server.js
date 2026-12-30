/*
 * Offline fixture server for the places that draw a network on the world map
 * (issues #22003, #22004), with no app, database or Docker stack:
 *
 *   /dashboard/<project>/network-sites/map   Network > Map
 *   /dashboard/<project>/dashboards/<id>     a dashboard with the Network Map
 *                                            widget
 *   /public-dashboard/<id>                   the same dashboard made public:
 *                                            its own index.ejs, rendered as
 *                                            its servers render it, and its
 *                                            own app (Public/Index.js)
 *
 * AppFixture.js draws the first two, with the Dashboard's Tailwind, theme and
 * font; ?theme=dark is read here, as the Dashboard sets its dark theme. All
 * are bundled with the app's esbuild config, and their network of stores is
 * Sites.js.
 */
const fs = require("fs");
const http = require("http");
const path = require("path");
const { createConfig } = require("../../../Common/UI/esbuild-config.js");
const {
  buildPublicDashboard,
  dashboardLocalesPlugin,
} = require("../../SuiteHelpers/FixtureLocalesBuild.js");
const { serveInterSubset } = require("../../SuiteHelpers/InterSubsets.js");
const esbuild = require("../../../Common/node_modules/esbuild");
const ejs = require("../../../Common/node_modules/ejs");

const repository = path.resolve(__dirname, "../../../..");
const common = path.join(repository, "packages/Common");
const dashboard = path.join(repository, "packages/App/FeatureSet/Dashboard");
const publicDashboard = path.join(
  repository,
  "packages/App/FeatureSet/PublicDashboard",
);
const publicTemplate = path.join(publicDashboard, "views/index.ejs");
const output =
  process.env.NETWORK_MAP_FIXTURE_OUTPUT ||
  path.join(repository, "output/playwright/network-map-ui/fixture");
const port = Number(process.env.NETWORK_MAP_FIXTURE_PORT || 4823);

const tailwind = path.join(common, "Static/Vendor/tailwind/tailwind-3.4.5.js");
const inter = path.join(common, "Static/Vendor/fonts/InterVariable.woff2");
/*
 * What every index.ejs loads after the Tailwind runtime, so a Persian page
 * (?lang=fa) is laid out right to left as production lays it out.
 */
const readingDirection = path.join(
  common,
  "UI/Styles/TailwindReadingDirection.js",
);

const configFor = (data) => {
  const config = createConfig({
    serviceName: data.serviceName,
    publicPath: data.publicPath,
    entryPoint: data.entryPoint,
    outdir: path.join(output, data.folder),
    additionalAlias: {
      Common: common,
      react: path.join(common, "node_modules/react"),
      "react-dom": path.join(common, "node_modules/react-dom"),
    },
    // The locales as the Dashboard's own build ships them (#8366).
    additionalPlugins: [dashboardLocalesPlugin()],
  });
  config.target = "es2022";
  config.loader[".js"] = "jsx";
  config.sourcemap = false;
  config.minify = false;
  config.logLevel = "warning";
  config.nodePaths = [
    path.join(common, "node_modules"),
    path.join(publicDashboard, "node_modules"),
    path.join(dashboard, "node_modules"),
  ];
  return config;
};

// Each bundle: where it is asked for, and the folder it is built into.
const APP_BUNDLE = { publicPath: "/app/", folder: "app" };
const PUBLIC_BUNDLE = {
  publicPath: "/public-dashboard/dist/",
  folder: "public",
};

const appConfig = configFor({
  ...APP_BUNDLE,
  serviceName: "network-map-app-fixture",
  entryPoint: path.join(__dirname, "AppFixture.js"),
});

// Index.js, which the public dashboard's template loads itself.
const publicConfig = configFor({
  ...PUBLIC_BUNDLE,
  serviceName: "network-map-public-fixture",
  entryPoint: path.join(__dirname, "Public", "Index.js"),
});

/*
 * The head the Dashboard's views/index.ejs writes: Inter as @font-face, the
 * `*` rule that draws every element in it, and the same tailwind.config
 * (class-based dark mode). ?theme=dark adds the class on <html> that
 * Theme.css reads, as the Dashboard does in dark mode. HOST is a made-up
 * domain nothing is ever asked of: the fixture answers in the page.
 */
const appHtml = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Network map preview</title><script>var q=new URLSearchParams(window.location.search);window.process={env:{HOST:"oneuptime.acme-retail.example",HTTP_PROTOCOL:"https",BILLING_ENABLED:"false",VERSION:"1.0.0",NODE_ENV:"development"}};window.global=window;if(q.get("theme")==="dark"){document.documentElement.classList.add("dark");}</script><script src="/tailwind.js"></script><script src="/tailwind-reading-direction.js"></script><script>tailwind.config={darkMode:"class",theme:{extend:{fontFamily:{display:["Inter","sans-serif"],body:["Inter","sans-serif"]}}}};</script><style>@font-face{font-family:'Inter';font-style:normal;font-weight:100 900;font-display:block;src:url('/fonts/InterVariable.woff2') format('woff2');}html,body{margin:0;background-color:#f9fafb}html.dark,html.dark body{background-color:#0f172a}*{box-sizing:border-box;font-family:Inter,ui-sans-serif,system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,sans-serif}</style></head><body class="h-full bg-gray-50"><div id="root"></div><script type="module" src="/app/AppFixture.js"></script></body></html>`;

/*
 * What the public dashboard's page server would put in env.js. HOST is this
 * server, so the app's API (/public-dashboard-api) is asked here - and
 * answered in the page, by PublicFixture.js.
 */
const publicEnvironment = {
  HOST: `127.0.0.1:${port}`,
  HTTP_PROTOCOL: "http",
  BILLING_ENABLED: "false",
  IS_ENTERPRISE_EDITION: "false",
  VERSION: "1.0.0",
  NODE_ENV: "development",
};

let themeModule = null;

const loadNodeModule = async (entry, name) => {
  const file = path.join(output, `${name}.cjs`);
  await esbuild.build({
    entryPoints: [entry],
    bundle: true,
    platform: "node",
    format: "cjs",
    outfile: file,
    logLevel: "warning",
  });
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  return require(file);
};

// The public page, as its servers render index.ejs for a Light dashboard.
const renderPublic = () => {
  return ejs.render(
    fs.readFileSync(publicTemplate, "utf8"),
    {
      title: "Dashboard",
      description: "Every store on one map",
      dashboardTheme: themeModule.getDashboardThemeHead(
        themeModule.parseDashboardTheme("Light"),
      ),
    },
    { filename: publicTemplate },
  );
};

const send = (response, file, type) => {
  response.setHeader("Content-Type", type);
  fs.createReadStream(file).pipe(response);
};

// A file of a bundle, when that is what is asked for; true once answered.
const sendBundleFile = (response, pathname, bundle) => {
  if (!pathname.startsWith(bundle.publicPath)) {
    return false;
  }

  const folder = path.join(output, bundle.folder);
  const file = path.resolve(folder, pathname.slice(bundle.publicPath.length));

  if (!file.startsWith(folder + path.sep) || !fs.existsSync(file)) {
    response.writeHead(404).end();
    return true;
  }

  send(
    response,
    file,
    file.endsWith(".css") ? "text/css" : "application/javascript",
  );
  return true;
};

async function main() {
  fs.mkdirSync(output, { recursive: true });
  themeModule = await loadNodeModule(
    path.join(common, "Types/Dashboard/DashboardTheme.ts"),
    "theme-module",
  );
  await Promise.all([
    esbuild.build(appConfig),
    buildPublicDashboard(publicConfig),
  ]);

  if (process.argv.includes("--build-only")) {
    return;
  }

  const server = http.createServer((request, response) => {
    const url = new URL(request.url, `http://127.0.0.1:${port}`);
    response.setHeader("Cache-Control", "no-store");
    // The maps draw from checked-in outlines alone: nothing is asked elsewhere.
    response.setHeader(
      "Content-Security-Policy",
      "connect-src 'self'; font-src 'self' data:; img-src 'self' data:;",
    );

    if (url.pathname === "/tailwind.js") {
      send(response, tailwind, "application/javascript");
      return;
    }

    if (url.pathname === "/tailwind-reading-direction.js") {
      send(response, readingDirection, "application/javascript");
      return;
    }

    if (url.pathname === "/fonts/InterVariable.woff2") {
      send(response, inter, "font/woff2");
      return;
    }

    if (
      sendBundleFile(response, url.pathname, APP_BUNDLE) ||
      sendBundleFile(response, url.pathname, PUBLIC_BUNDLE)
    ) {
      return;
    }

    if (url.pathname === "/public-dashboard/env.js") {
      response.setHeader("Content-Type", "application/javascript");
      response.end(
        `window.process = { env: ${JSON.stringify(publicEnvironment)} };`,
      );
      return;
    }

    if (url.pathname === "/public-dashboard/assets/js/tailwind-3.4.5.js") {
      send(response, tailwind, "application/javascript");
      return;
    }

    // Inter, split by script, as the public dashboard's template names it.
    if (serveInterSubset(url.pathname, response)) {
      return;
    }

    if (url.pathname === "/favicon.ico") {
      response.writeHead(204).end();
      return;
    }

    /*
     * Nothing the pages ask an API for over HTTP: the fixtures answer it in
     * the page, and record anything they do not know.
     */
    if (
      url.pathname.startsWith("/public-dashboard-api/") ||
      url.pathname.startsWith("/public-dashboard/assets/") ||
      url.pathname.startsWith("/api/")
    ) {
      response.writeHead(404).end();
      return;
    }

    response.setHeader("Content-Type", "text/html");
    response.end(
      url.pathname.startsWith("/public-dashboard/") ? renderPublic() : appHtml,
    );
  });

  server.listen(port, "127.0.0.1", () => {
    console.log(
      `Network map fixture ready at http://127.0.0.1:${port}/dashboard/10000000-0000-4000-8000-0000000022a3/network-sites/map`,
    );
  });
  process.on("SIGTERM", () => {
    return server.close();
  });
  process.on("SIGINT", () => {
    return server.close();
  });
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
