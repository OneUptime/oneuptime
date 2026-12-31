/* Offline fixture server for Incidents -> Postmortems, an incident's Postmortem page and Postmortem Statuses. No app/API server needed. */
const fs = require("fs");
const http = require("http");
const path = require("path");
const { createConfig } = require("../../../Common/UI/esbuild-config.js");
const {
  dashboardLocalesPlugin,
} = require("../../SuiteHelpers/FixtureLocalesBuild.js");
const esbuild = require("../../../Common/node_modules/esbuild");
const repository = path.resolve(__dirname, "../../../..");
const output = path.join(
  repository,
  "output/playwright/postmortems-ui/fixture",
);
const port = Number(process.env.POSTMORTEMS_FIXTURE_PORT || 4447);
const config = createConfig({
  serviceName: "postmortems-fixture",
  publicPath: "/dist/",
  entryPoint: path.join(__dirname, "Fixture.js"),
  outdir: output,
  additionalAlias: {
    Common: path.join(repository, "packages/Common"),
    react: path.join(repository, "packages/Common/node_modules/react"),
    "react-dom": path.join(
      repository,
      "packages/Common/node_modules/react-dom",
    ),
    // One copy of the shared-document packages, as Common's editor uses them.
    yjs: path.join(repository, "packages/Common/node_modules/yjs"),
    "y-protocols": path.join(
      repository,
      "packages/Common/node_modules/y-protocols",
    ),
    lib0: path.join(repository, "packages/Common/node_modules/lib0"),
  },
  // The locales as the Dashboard's own build ships them (#8366).
  additionalPlugins: [dashboardLocalesPlugin()],
});
config.target = "es2022";
config.loader[".js"] = "jsx";
config.sourcemap = false;
config.minify = false;
config.logLevel = "warning";
const tailwind = path.join(
  repository,
  "packages/Common/Static/Vendor/tailwind/tailwind-3.4.5.js",
);
/*
 * Tailwind's left and right utilities as the start and end of a line, by
 * the page's reading direction, so a Persian page (lang=fa, dir="rtl") is
 * laid out as production lays it out.
 */
const readingDirection = path.join(
  repository,
  "packages/Common/UI/Styles/TailwindReadingDirection.js",
);
// People's pictures load from /api/user/profile-picture/:userId: the Dashboard's blank picture.
const blankProfilePicture = path.join(
  repository,
  "packages/Common/UI/Images/users/blank-profile.svg",
);
// The Dashboard's own font, so the tiles, the table and the card are measured as they are drawn.
const font = path.join(
  repository,
  "packages/Common/Static/Vendor/fonts/InterVariable.woff2",
);
// ?theme=dark draws the page as the Dashboard does in dark mode: the class on <html> that Theme.css and Tailwind's dark: variants read.
const env = `{HOST:"localhost",HTTP_PROTOCOL:"http",BILLING_ENABLED:"false",VERSION:"1.0.0",NODE_ENV:"development"}`;
const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Postmortems preview</title><script>window.process={env:${env}};window.global=window;if(new URLSearchParams(window.location.search).get("theme")==="dark"){document.documentElement.classList.add("dark");}</script><script src="/tailwind.js"></script><script src="/tailwind-reading-direction.js"></script><script>tailwind.config={darkMode:"class",theme:{extend:{fontFamily:{display:["Inter","sans-serif"],body:["Inter","sans-serif"]}}}};</script><style>@font-face{font-family:'Inter';font-style:normal;font-weight:100 900;font-display:block;src:url('/fonts/InterVariable.woff2') format('woff2');}body{margin:0;background:var(--ou-background-primary,#f8fafc)}*{box-sizing:border-box;font-family:Inter,ui-sans-serif,system-ui,sans-serif}</style></head><body><div id="root"></div><script type="module" src="/dist/Fixture.js"></script></body></html>`;
// The picture the rich postmortem shows (note=rich): the primary's disk filling up, then freed.
const DISK_USAGE_SVG = `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="200" viewBox="0 0 640 200">
<rect width="640" height="200" fill="#ffffff"/>
<g stroke="#e5e7eb"><line x1="48" y1="20" x2="630" y2="20"/><line x1="48" y1="95" x2="630" y2="95"/><line x1="48" y1="170" x2="630" y2="170"/></g>
<g fill="#6b7280" font-family="sans-serif" font-size="11"><text x="8" y="24">100%</text><text x="14" y="99">50%</text><text x="22" y="174">0%</text><text x="48" y="192">08:00</text><text x="330" y="192">09:00</text><text x="596" y="192">10:00</text></g>
<line x1="48" y1="27.5" x2="630" y2="27.5" stroke="#dc2626" stroke-dasharray="4 4"/>
<text x="560" y="42" fill="#dc2626" font-family="sans-serif" font-size="11">95% alert</text>
<path d="M48 110 L180 104 L300 82 L360 48 L392 20 L436 20 L452 92 L630 98 L630 170 L48 170 Z" fill="#e0e7ff"/>
<path d="M48 110 L180 104 L300 82 L360 48 L392 20 L436 20 L452 92 L630 98" fill="none" stroke="#4f46e5" stroke-width="2"/>
</svg>`;
/*
 * A test holds the picture back by a name in its page's "held-picture" cookie,
 * and lets it come with /pictures/let-come?name=<name>.
 *
 * The server holds it, not Playwright's page.route: while a page's requests
 * are routed, Chromium fetches a picture again each time it is drawn, so one
 * that has just come would still print blank.
 */
const holds = new Map();
function holdOf(name) {
  if (!holds.has(name)) {
    const hold = {};
    hold.isLetCome = new Promise((resolve) => {
      hold.letCome = resolve;
    });
    holds.set(name, hold);
  }
  return holds.get(name);
}
async function main() {
  fs.mkdirSync(output, { recursive: true });
  await esbuild.build(config);
  const server = http.createServer((request, response) => {
    const url = new URL(request.url, `http://127.0.0.1:${port}`);
    response.setHeader("Cache-Control", "no-store");
    response.setHeader(
      "Content-Security-Policy",
      "connect-src 'self'; font-src 'self' data:;",
    );
    if (url.pathname === "/tailwind.js") {
      response.setHeader("Content-Type", "application/javascript");
      fs.createReadStream(tailwind).pipe(response);
      return;
    }
    if (url.pathname === "/pictures/disk-usage.svg") {
      const held = /\bheld-picture=([\w-]+)/.exec(request.headers.cookie || "");
      const send = () => {
        response.setHeader("Content-Type", "image/svg+xml");
        response.end(DISK_USAGE_SVG);
      };
      if (held) {
        void holdOf(held[1]).isLetCome.then(send);
      } else {
        send();
      }
      return;
    }
    if (url.pathname === "/pictures/let-come") {
      holdOf(url.searchParams.get("name")).letCome();
      response.end();
      return;
    }
    if (url.pathname.includes("/user/profile-picture/")) {
      response.setHeader("Content-Type", "image/svg+xml");
      fs.createReadStream(blankProfilePicture).pipe(response);
      return;
    }
    if (url.pathname === "/tailwind-reading-direction.js") {
      response.setHeader("Content-Type", "application/javascript");
      fs.createReadStream(readingDirection).pipe(response);
      return;
    }
    if (url.pathname === "/fonts/InterVariable.woff2") {
      response.setHeader("Content-Type", "font/woff2");
      fs.createReadStream(font).pipe(response);
      return;
    }
    if (url.pathname.startsWith("/dist/")) {
      const file = path.resolve(output, url.pathname.slice(6));
      if (!file.startsWith(output + path.sep) || !fs.existsSync(file)) {
        response.writeHead(404).end();
        return;
      }
      response.setHeader(
        "Content-Type",
        file.endsWith(".css") ? "text/css" : "application/javascript",
      );
      fs.createReadStream(file).pipe(response);
      return;
    }
    response.setHeader("Content-Type", "text/html");
    response.end(html);
  });
  server.listen(port, "127.0.0.1", () => {
    console.log(
      `Postmortems fixture ready at http://127.0.0.1:${port}/dashboard/10000000-0000-4000-8000-0000000000a1/incidents/postmortems`,
    );
  });
  process.on("SIGTERM", () => server.close());
  process.on("SIGINT", () => server.close());
}
main().catch((error) => {
  console.error(error);
  process.exit(1);
});
