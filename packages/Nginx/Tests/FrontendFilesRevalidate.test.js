/**
 * The sign-in pages', the Dashboard's and the Admin Dashboard's own files,
 * kept by the browser and asked for again, not downloaded whole on every
 * load (#12400).
 *
 * /accounts, /dashboard and /admin add "no-cache, no-store, must-revalidate"
 * so that no browser and no cache keeps one of their pages. They added it to
 * every answer, though: to a development build's Index.js, build.json, the
 * reading-direction script, the icons and the images too, which the App
 * sends as "public, max-age=0, must-revalidate" with an ETag, to be kept and
 * asked for again (App/FeatureSet/Frontend/FrontendStaticFiles.ts). nginx
 * cannot replace a header, only add one, so the browser saw no-store beside
 * the App's header, kept none of those files, and downloaded each whole on
 * every load, reload and new tab of the Dashboard. Now nginx adds nothing to
 * what the App says may be kept and asked again, and still adds no-store to
 * every page, to env.js and to every error ($spa_cache_control in
 * default.conf.template).
 *
 * Through a real nginx on the shipped config (RealNginx.js), in front of a
 * stand-in for the App that answers these frontends as it does: its files
 * public, with an ETag and a 304 when asked with it; env.js, and a page that
 * carries its settings, private and no-store; a page whose settings could
 * not be built with no Cache-Control at all; a file it does not have, 404
 * no-store.
 */

const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const { nginxSkipReason, startNginx: startRealNginx } = require("./RealNginx");

const ONEUPTIME_HOST = "oneuptime.example.com";

// The three frontends whose locations add no-store to their pages.
const FRONTENDS = ["accounts", "dashboard", "admin"];

// What the App sends with each of these frontends' files, and with env.js.
const REVALIDATED = "public, max-age=0, must-revalidate";
const ENVIRONMENT = "private, no-store, no-cache, must-revalidate";

// What these locations add to a page and an error.
const NO_STORE = "no-cache, no-store, must-revalidate";

const LAST_MODIFIED = "Tue, 01 Dec 2026 08:00:00 GMT";

// The files a frontend sends that are not named for their content.
const FILES = [
  ["dist/Index.js", "application/javascript; charset=UTF-8"],
  ["dist/build.json", "application/json; charset=UTF-8"],
  [
    "assets/js/tailwind-reading-direction.js",
    "application/javascript; charset=UTF-8",
  ],
  ["assets/img/favicons/favicon.ico", "image/vnd.microsoft.icon"],
  ["assets/img/logo.svg", "image/svg+xml"],
];

// A stock install's container environment, IPv4 only.
function containerEnvironment(appPort) {
  return {
    APP_PORT: String(appPort),
    HOME_PORT: "1444",
    HOST: ONEUPTIME_HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.1",
    SERVER_APP_HOSTNAME: "127.0.0.1",
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_STATUS_PAGE_PROXY_CACHE: "true",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
  };
}

function etagOf(address) {
  return `"${crypto.createHash("sha1").update(address).digest("hex")}"`;
}

/*
 * The App, as it answers a frontend under /accounts, /dashboard or /admin.
 * Its files go public, max-age=0, must-revalidate, with an ETag and a
 * Last-Modified; asked with the ETag, a 304 with the same Cache-Control and
 * no Content-Type, as the App's file server sends it. env.js, and the page,
 * which carries its settings, go private and no-store. A page whose settings
 * could not be built goes with no Cache-Control. A file it does not have is
 * a 404, no-store. Every request that reaches it is counted.
 */
async function startApp() {
  const requests = [];

  const server = http.createServer((request, response) => {
    const url = request.url || "/";

    requests.push({ url, ifNoneMatch: request.headers["if-none-match"] });

    const file = FILES.find(([name]) => {
      return FRONTENDS.some((frontend) => {
        return url === `/${frontend}/${name}`;
      });
    });

    if (file) {
      const etag = etagOf(url);
      const headers = {
        "Cache-Control": REVALIDATED,
        ETag: etag,
        "Last-Modified": LAST_MODIFIED,
      };

      if (request.headers["if-none-match"] === etag) {
        response.writeHead(304, headers);
        response.end();
        return;
      }

      response.writeHead(200, { ...headers, "Content-Type": file[1] });
      response.end(`the file ${url}\n`.repeat(100));
      return;
    }

    if (/^\/[a-z]+\/env\.js$/.test(url)) {
      response.writeHead(200, {
        "Content-Type": "application/javascript; charset=utf-8",
        "Cache-Control": ENVIRONMENT,
      });
      response.end("window.process = { env: {} };");
      return;
    }

    if (/\/assets\/img\/gone\.png$/.test(url)) {
      response.writeHead(404, {
        "Content-Type": "text/plain; charset=utf-8",
        "Cache-Control": "no-store",
      });
      response.end("Not found");
      return;
    }

    // A page the App would call public: an HTML file in a public folder.
    if (/\/assets\/page\.html$/.test(url)) {
      response.writeHead(200, {
        "Content-Type": "text/html; charset=UTF-8",
        "Cache-Control": REVALIDATED,
        ETag: etagOf(url),
      });
      response.end("<!doctype html><title>A file</title>");
      return;
    }

    if (/\/page-without-settings$/.test(url)) {
      response.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
      response.end("<!doctype html><title>OneUptime</title><div id=root>");
      return;
    }

    response.writeHead(200, {
      "Content-Type": "text/html; charset=utf-8",
      "Cache-Control": ENVIRONMENT,
    });
    response.end("<!doctype html><title>OneUptime</title><div id=root>");
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    // The requests for `url` that reached the App.
    reached: (url) => {
      return requests.filter((request) => {
        return request.url === url;
      });
    },
    // Stopped as a container is: every connection refused from now on.
    close: () => {
      return new Promise((resolve) => {
        server.close(() => {
          resolve();
        });
        server.closeAllConnections();
      });
    },
  };
}

function startNginx(app) {
  return startRealNginx(containerEnvironment(app.port));
}

/*
 * A browser's GET of `address`, with `headers`: the status, every
 * Cache-Control header as it arrived (two when nginx added one to the
 * App's), and the rest of what decides what the browser keeps.
 */
function fetchFrom(port, address, headers = {}) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: address,
        headers: { Host: ONEUPTIME_HOST, ...headers },
      },
      (response) => {
        const cacheControl = [];

        for (let index = 0; index < response.rawHeaders.length; index += 2) {
          if (response.rawHeaders[index].toLowerCase() === "cache-control") {
            cacheControl.push(response.rawHeaders[index + 1]);
          }
        }

        const chunks = [];

        response.on("data", (chunk) => {
          chunks.push(chunk);
        });
        response.on("end", () => {
          resolve({
            status: response.statusCode,
            cacheControl,
            etag: response.headers["etag"],
            lastModified: response.headers["last-modified"],
            frameOptions: response.headers["x-frame-options"],
            contentTypeOptions: response.headers["x-content-type-options"],
            body: Buffer.concat(chunks).toString(),
          });
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

// Whether a browser may keep what it was sent: no no-store in any header.
function isKept(answer) {
  return !answer.cacheControl.join(", ").toLowerCase().includes("no-store");
}

let app = null;
let nginx = null;

test.before(async () => {
  if (nginxSkipReason) {
    return;
  }

  app = await startApp();
  nginx = await startNginx(app);
});

test.after(async () => {
  if (nginx) {
    await nginx.stop();
  }

  if (app) {
    await app.close();
  }
});

test(
  "a frontend's file reaches the browser with the App's Cache-Control alone, and its ETag: kept, to be asked again",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const frontend of FRONTENDS) {
      for (const [name] of FILES) {
        const address = `/${frontend}/${name}`;
        const answer = await fetchFrom(nginx.port, address);

        assert.deepEqual(
          {
            address,
            status: answer.status,
            cacheControl: answer.cacheControl,
            etag: answer.etag,
            lastModified: answer.lastModified,
          },
          {
            address,
            status: 200,
            cacheControl: [REVALIDATED],
            etag: etagOf(address),
            lastModified: LAST_MODIFIED,
          },
        );
        assert.ok(isKept(answer), address);

        // The location's other headers are still sent with it.
        assert.equal(answer.frameOptions, "DENY", address);
        assert.equal(answer.contentTypeOptions, "nosniff", address);
      }
    }
  },
);

test(
  "asked again with its ETag, the file is a 304 from the App, with nothing added that would make the browser drop it",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const frontend of FRONTENDS) {
      for (const [name] of FILES) {
        const address = `/${frontend}/${name}`;
        const before = app.reached(address).length;
        const answer = await fetchFrom(nginx.port, address, {
          "If-None-Match": etagOf(address),
        });

        assert.deepEqual(
          {
            address,
            status: answer.status,
            cacheControl: answer.cacheControl,
            body: answer.body,
          },
          { address, status: 304, cacheControl: [REVALIDATED], body: "" },
        );

        // Asked of the App each time: nginx keeps none of these itself.
        assert.equal(app.reached(address).length, before + 1, address);
      }
    }
  },
);

test(
  "reloading the Dashboard: the page again, whole and kept by no one, and its entry script a 304",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // The first load.
    const page = await fetchFrom(nginx.port, "/dashboard");
    const entry = await fetchFrom(nginx.port, "/dashboard/dist/Index.js");

    assert.equal(page.status, 200);
    assert.ok(!isKept(page), page.cacheControl.join(" + "));
    assert.equal(entry.status, 200);
    assert.ok(isKept(entry));

    // The reload: the browser has no copy of the page, and asks for the script again.
    const pageAgain = await fetchFrom(nginx.port, "/dashboard");
    const entryAgain = await fetchFrom(nginx.port, "/dashboard/dist/Index.js", {
      "If-None-Match": entry.etag,
    });

    assert.equal(pageAgain.status, 200);
    assert.ok(pageAgain.body.includes("<div id=root>"));
    assert.equal(entryAgain.status, 304);
    assert.equal(entryAgain.body, "");
  },
);

test(
  "a page is kept by no one: no-store beside the App's own private no-store, and on a page the App sent without a Cache-Control",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const frontend of FRONTENDS) {
      for (const address of [`/${frontend}`, `/${frontend}/project/monitors`]) {
        const answer = await fetchFrom(nginx.port, address);

        assert.deepEqual(
          { address, status: answer.status, cacheControl: answer.cacheControl },
          { address, status: 200, cacheControl: [ENVIRONMENT, NO_STORE] },
        );
      }

      const address = `/${frontend}/page-without-settings`;
      const withoutSettings = await fetchFrom(nginx.port, address);

      assert.deepEqual(
        {
          address,
          status: withoutSettings.status,
          cacheControl: withoutSettings.cacheControl,
        },
        { address, status: 200, cacheControl: [NO_STORE] },
      );
    }
  },
);

test(
  "a page the App would call public, an HTML file, is still no-store",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const frontend of FRONTENDS) {
      const answer = await fetchFrom(
        nginx.port,
        `/${frontend}/assets/page.html`,
      );

      assert.deepEqual(answer.cacheControl, [REVALIDATED, NO_STORE]);
      assert.ok(!isKept(answer));
    }
  },
);

test(
  "env.js stays private and no-store: the App's own header, and no-store beside it",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const frontend of FRONTENDS) {
      const answer = await fetchFrom(nginx.port, `/${frontend}/env.js`);

      assert.equal(answer.status, 200);
      assert.deepEqual(answer.cacheControl, [ENVIRONMENT, NO_STORE]);
    }
  },
);

test(
  "an error is kept by no one: a file the App does not have, and nginx's own 502 while the App is down",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // An App and an nginx of this test's own, as it stops the App.
    const ownApp = await startApp();
    const ownNginx = await startNginx(ownApp);

    try {
      for (const frontend of FRONTENDS) {
        const missing = await fetchFrom(
          ownNginx.port,
          `/${frontend}/assets/img/gone.png`,
        );

        assert.equal(missing.status, 404);
        assert.deepEqual(missing.cacheControl, ["no-store", NO_STORE]);
      }

      await ownApp.close();

      for (const frontend of FRONTENDS) {
        for (const address of [
          `/${frontend}`,
          `/${frontend}/dist/build.json`,
        ]) {
          const answer = await fetchFrom(ownNginx.port, address);

          assert.deepEqual(
            {
              address,
              status: answer.status,
              cacheControl: answer.cacheControl,
            },
            { address, status: 502, cacheControl: [NO_STORE] },
          );
        }
      }
    } finally {
      await ownNginx.stop();
      await ownApp.close();
    }
  },
);
