/*
 * Offline fixture server for the two places that draw a network on the world
 * map (issue #22003), with no app, database or Docker stack:
 *
 *   /dashboard/<project>/network-sites/map   Network > Map
 *   /dashboard/<project>/dashboards/<id>     a dashboard with the Network Map
 *                                            widget
 *
 * AppFixture.js draws both, bundled with the app's esbuild config and drawn
 * with the Dashboard's Tailwind, theme and font. Its network of stores is
 * Sites.js. ?theme=dark is read here, as the Dashboard sets its dark theme.
 */
const fs = require("fs");
const http = require("http");
const path = require("path");
const { createConfig } = require("../../../Common/UI/esbuild-config.js");
const {
  dashboardLocalesPlugin,
} = require("../../SuiteHelpers/FixtureLocalesBuild.js");
const esbuild = require("../../../Common/node_modules/esbuild");

const repository = path.resolve(__dirname, "../../../..");
const common = path.join(repository, "packages/Common");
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

const config = createConfig({
  serviceName: "network-map-fixture",
  publicPath: "/app/",
  entryPoint: path.join(__dirname, "AppFixture.js"),
  outdir: output,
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

/*
 * The head the Dashboard's views/index.ejs writes: Inter as @font-face, the
 * `*` rule that draws every element in it, and the same tailwind.config
 * (class-based dark mode). ?theme=dark adds the class on <html> that
 * Theme.css reads, as the Dashboard does in dark mode. HOST is a made-up
 * domain nothing is ever asked of: the fixture answers in the page.
 */
const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Network map preview</title><script>var q=new URLSearchParams(window.location.search);window.process={env:{HOST:"oneuptime.acme-retail.example",HTTP_PROTOCOL:"https",BILLING_ENABLED:"false",VERSION:"1.0.0",NODE_ENV:"development"}};window.global=window;if(q.get("theme")==="dark"){document.documentElement.classList.add("dark");}</script><script src="/tailwind.js"></script><script src="/tailwind-reading-direction.js"></script><script>tailwind.config={darkMode:"class",theme:{extend:{fontFamily:{display:["Inter","sans-serif"],body:["Inter","sans-serif"]}}}};</script><style>@font-face{font-family:'Inter';font-style:normal;font-weight:100 900;font-display:block;src:url('/fonts/InterVariable.woff2') format('woff2');}html,body{margin:0;background-color:#f9fafb}html.dark,html.dark body{background-color:#0f172a}*{box-sizing:border-box;font-family:Inter,ui-sans-serif,system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,sans-serif}</style></head><body class="h-full bg-gray-50"><div id="root"></div><script type="module" src="/app/AppFixture.js"></script></body></html>`;

const send = (response, file, type) => {
  response.setHeader("Content-Type", type);
  fs.createReadStream(file).pipe(response);
};

async function main() {
  fs.mkdirSync(output, { recursive: true });
  await esbuild.build(config);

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

    if (url.pathname.startsWith("/app/")) {
      const file = path.resolve(output, url.pathname.slice("/app/".length));

      if (!file.startsWith(output + path.sep) || !fs.existsSync(file)) {
        response.writeHead(404).end();
        return;
      }

      send(
        response,
        file,
        file.endsWith(".css") ? "text/css" : "application/javascript",
      );
      return;
    }

    if (url.pathname === "/favicon.ico") {
      response.writeHead(204).end();
      return;
    }

    response.setHeader("Content-Type", "text/html");
    response.end(html);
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
