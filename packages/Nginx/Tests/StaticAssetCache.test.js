/**
 * The frontends' content-hashed chunks and versioned assets, kept at the
 * ingress after their first visitor (#12395).
 *
 * A first view of a status page loads its chunks, stylesheets, the Tailwind
 * runtime and its fonts, and an outage crowd is mostly first views, which no
 * browser cache helps: each of those files was the App's to send, on the
 * event loop that answers the API, while it was busiest - and none of them
 * loaded while it restarted. Each names one file for all time, which the App
 * says may be kept a year (App/FeatureSet/Frontend/FrontendStaticFiles.ts),
 * so nginx now keeps it and answers every visitor after the first itself, on
 * OneUptime's host and on a status page's own domain, while the App is up or
 * not.
 *
 * Inter, which every page of the product draws from the same files at
 * /oneuptime-assets/fonts/inter on every host (#12399), is kept the same way,
 * one copy for all of them, and so is Vazirmatn, Inter's face for Arabic and
 * Persian letters, one file at /oneuptime-assets/fonts/vazirmatn (#12653).
 *
 * Through a real nginx on the shipped config (RealNginx.js), in front of a
 * stand-in for the App that answers these files as it does: the year-long
 * Cache-Control, the brotli or gzip a browser takes with Vary:
 * Accept-Encoding (Common/Server/Utils/PrecompressedFiles.ts), and 404
 * no-store for a chunk it does not have.
 */

const assert = require("node:assert/strict");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const zlib = require("node:zlib");

const {
  defaultConfInPrefix,
  nginxSkipReason,
  startNginx: startRealNginx,
} = require("./RealNginx");
const { readTemplate } = require("./NginxConfigParser");

const ONEUPTIME_HOST = "oneuptime.example.com";
const CUSTOM_DOMAIN = "status.acme.example";

// What a browser sends over https, over plain http, and what a script may send.
const BROTLI_AND_GZIP = "gzip, deflate, br, zstd";
const GZIP_ONLY = "gzip, deflate";
const NEITHER = "identity";

const IMMUTABLE = "public, max-age=31536000, immutable";

const SCRIPT = Buffer.from(
  "export const statusPage = () => { return 'operational'; };\n".repeat(200),
);
const FONT = Buffer.from("wOF2 a font's bytes".repeat(100));
const INTER_SUBSET = Buffer.from("wOF2 Inter's latin letters".repeat(100));
const ARABIC_SCRIPT_FONT = Buffer.from(
  "wOF2 Vazirmatn's Arabic letters".repeat(100),
);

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

/*
 * The App, as it answers a frontend's files: a hashed chunk and the Tailwind
 * runtime as their brotli or gzip when the browser takes one (Vary:
 * Accept-Encoding), a font as it is, each with the year-long Cache-Control;
 * the build's entry, Index.js, to be asked again; a chunk it does not have,
 * 404 no-store. Every request that reaches it is counted.
 */
async function startApp() {
  const requests = [];

  const server = http.createServer((request, response) => {
    const url = request.url || "/";
    const acceptEncoding = request.headers["accept-encoding"] || "";

    requests.push({ url, host: request.headers.host, acceptEncoding });

    if (/\/dist\/missing-[A-Z0-9]{8,}\.js$/.test(url)) {
      response.writeHead(404, {
        "Content-Type": "text/plain",
        "Cache-Control": "no-store",
      });
      response.end("Not Found");
      return;
    }

    if (/\/dist\/Index\.js$/.test(url)) {
      response.writeHead(200, {
        "Content-Type": "application/javascript; charset=UTF-8",
        "Cache-Control": "public, max-age=0, must-revalidate",
      });
      response.end(SCRIPT);
      return;
    }

    if (/\/assets\/fonts\/.+\.woff2$/.test(url)) {
      response.writeHead(200, {
        "Content-Type": "font/woff2",
        "Cache-Control": IMMUTABLE,
      });
      response.end(FONT);
      return;
    }

    // Inter's subsets, as the vendored-asset mount answers them on every host.
    if (
      /^\/oneuptime-assets\/fonts\/inter\/inter-[a-z-]+\.[0-9a-f]{10}\.woff2$/.test(
        url,
      )
    ) {
      response.writeHead(200, {
        "Content-Type": "font/woff2",
        "Cache-Control": IMMUTABLE,
      });
      response.end(INTER_SUBSET);
      return;
    }

    // Vazirmatn, the same way.
    if (
      /^\/oneuptime-assets\/fonts\/vazirmatn\/vazirmatn-arabic\.[0-9a-f]{10}\.woff2$/.test(
        url,
      )
    ) {
      response.writeHead(200, {
        "Content-Type": "font/woff2",
        "Cache-Control": IMMUTABLE,
      });
      response.end(ARABIC_SCRIPT_FONT);
      return;
    }

    if (
      /\/dist\/.+-[A-Z0-9]{8,}\.(js|css)$/.test(url) ||
      /\/assets\/js\/tailwind-[0-9.]+\.js$/.test(url)
    ) {
      const encoding = /\bbr\b/.test(acceptEncoding)
        ? "br"
        : /\bgzip\b/.test(acceptEncoding)
          ? "gzip"
          : undefined;
      const body =
        encoding === "br"
          ? zlib.brotliCompressSync(SCRIPT)
          : encoding === "gzip"
            ? zlib.gzipSync(SCRIPT)
            : SCRIPT;

      response.writeHead(200, {
        "Content-Type": "application/javascript; charset=UTF-8",
        "Cache-Control": IMMUTABLE,
        Vary: "Accept-Encoding",
        "Content-Length": body.length,
        ...(encoding ? { "Content-Encoding": encoding } : {}),
      });
      response.end(body);
      return;
    }

    response.writeHead(404, { "Cache-Control": "no-store" });
    response.end();
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    // The requests for `url` that reached the App, on `host` if named.
    reached: (url, host) => {
      return requests.filter((request) => {
        return request.url === url && (!host || request.host === host);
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
  return startRealNginx(containerEnvironment(app.port), {
    checkRendered: (rendered, prefix) => {
      assert.ok(
        rendered.includes(`proxy_cache_path ${prefix}/static-asset-cache `),
        "the static asset cache is rendered, in nginx's prefix",
      );
    },
  });
}

/*
 * A visitor's GET of `address` on `host`, sending `acceptEncoding`: what they
 * were served - its body as it decodes - and whether from the cache.
 */
function fetchFile(port, host, address, acceptEncoding = BROTLI_AND_GZIP) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: address,
        headers: { Host: host, "Accept-Encoding": acceptEncoding },
      },
      (response) => {
        const chunks = [];

        response.on("data", (chunk) => {
          chunks.push(chunk);
        });
        response.on("end", () => {
          const raw = Buffer.concat(chunks);
          const contentEncoding = response.headers["content-encoding"];
          const body =
            contentEncoding === "br"
              ? zlib.brotliDecompressSync(raw)
              : contentEncoding === "gzip"
                ? zlib.gunzipSync(raw)
                : raw;

          resolve({
            status: response.statusCode,
            cacheStatus: response.headers["x-cache-status"],
            cacheControl: response.headers["cache-control"],
            contentEncoding,
            body,
          });
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

// One App and one nginx for the tests that keep the App up: each asks for files of its own.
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
  "a hashed chunk on OneUptime's host: every visitor after the first is served it by nginx, and a browser still keeps it a year",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/chunk-FIRSTVIEW.js";

    const first = await fetchFile(nginx.port, ONEUPTIME_HOST, address);
    const second = await fetchFile(nginx.port, ONEUPTIME_HOST, address);
    const third = await fetchFile(nginx.port, ONEUPTIME_HOST, address);

    assert.deepEqual(
      [first, second, third].map((visitor) => {
        return {
          status: visitor.status,
          cacheStatus: visitor.cacheStatus,
          cacheControl: visitor.cacheControl,
          sameFile: visitor.body.equals(SCRIPT),
        };
      }),
      [
        {
          status: 200,
          cacheStatus: "MISS",
          cacheControl: IMMUTABLE,
          sameFile: true,
        },
        {
          status: 200,
          cacheStatus: "HIT",
          cacheControl: IMMUTABLE,
          sameFile: true,
        },
        {
          status: 200,
          cacheStatus: "HIT",
          cacheControl: IMMUTABLE,
          sameFile: true,
        },
      ],
    );
    assert.equal(app.reached(address).length, 1);
  },
);

test(
  "ten first visitors at once: the App is asked once",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/chunk-TENATONCE.js";

    const visitors = await Promise.all(
      Array.from({ length: 10 }, () => {
        return fetchFile(nginx.port, ONEUPTIME_HOST, address);
      }),
    );

    for (const visitor of visitors) {
      assert.equal(visitor.status, 200);
      assert.ok(visitor.body.equals(SCRIPT));
    }

    assert.equal(app.reached(address).length, 1);
  },
);

test(
  "on a status page's own domain the same, its copy kept apart from OneUptime's host's",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/chunk-TWOHOSTS.js";

    await fetchFile(nginx.port, ONEUPTIME_HOST, address);
    assert.equal(
      (await fetchFile(nginx.port, ONEUPTIME_HOST, address)).cacheStatus,
      "HIT",
    );

    // The App picks the frontend by host on a custom domain: its own copy.
    const first = await fetchFile(nginx.port, CUSTOM_DOMAIN, address);
    const second = await fetchFile(nginx.port, CUSTOM_DOMAIN, address);

    assert.equal(first.cacheStatus, "MISS");
    assert.equal(second.cacheStatus, "HIT");
    assert.ok(second.body.equals(SCRIPT));
    assert.equal(second.cacheControl, IMMUTABLE);
    assert.equal(app.reached(address, CUSTOM_DOMAIN).length, 1);

    // A custom domain's chunks at its root are kept too.
    const atItsRoot = "/dist/chunk-ATTHEROOT.js";

    await fetchFile(nginx.port, CUSTOM_DOMAIN, atItsRoot);
    assert.equal(
      (await fetchFile(nginx.port, CUSTOM_DOMAIN, atItsRoot)).cacheStatus,
      "HIT",
    );
    assert.equal(app.reached(atItsRoot).length, 1);
  },
);

test(
  "each Accept-Encoding gets the copy the App encoded for it, and each is asked of the App once",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/chunk-ENCODINGS.js";

    for (const [acceptEncoding, contentEncoding] of [
      [BROTLI_AND_GZIP, "br"],
      [GZIP_ONLY, "gzip"],
      [NEITHER, undefined],
    ]) {
      for (const expected of ["MISS", "HIT"]) {
        const visitor = await fetchFile(
          nginx.port,
          ONEUPTIME_HOST,
          address,
          acceptEncoding,
        );

        assert.deepEqual(
          {
            acceptEncoding,
            cacheStatus: visitor.cacheStatus,
            contentEncoding: visitor.contentEncoding,
            sameFile: visitor.body.equals(SCRIPT),
          },
          {
            acceptEncoding,
            cacheStatus: expected,
            contentEncoding,
            sameFile: true,
          },
        );
      }
    }

    assert.deepEqual(
      app.reached(address).map((request) => {
        return request.acceptEncoding;
      }),
      [BROTLI_AND_GZIP, GZIP_ONLY, NEITHER],
    );
  },
);

test(
  "the Tailwind runtime and a font are kept the same way",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const [address, file] of [
      ["/status-page/assets/js/tailwind-3.4.5.js", SCRIPT],
      ["/status-page/assets/fonts/inter-latin-400.woff2", FONT],
    ]) {
      const first = await fetchFile(nginx.port, ONEUPTIME_HOST, address);
      const second = await fetchFile(nginx.port, ONEUPTIME_HOST, address);

      assert.deepEqual(
        [first.cacheStatus, second.cacheStatus],
        ["MISS", "HIT"],
        address,
      );
      assert.ok(second.body.equals(file), address);
      assert.equal(second.cacheControl, IMMUTABLE, address);
      assert.equal(app.reached(address).length, 1, address);
    }
  },
);

test(
  "Inter's subsets: nginx keeps one copy for OneUptime's host and every status page's domain, a year and immutable (#12399)",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address =
      "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff2";

    const visitors = [
      await fetchFile(nginx.port, ONEUPTIME_HOST, address),
      await fetchFile(nginx.port, ONEUPTIME_HOST, address),
      // A status page on its own domain: the same file, from the same copy.
      await fetchFile(nginx.port, CUSTOM_DOMAIN, address),
      await fetchFile(nginx.port, "status.another.example", address),
    ];

    assert.deepEqual(
      visitors.map((visitor) => {
        return {
          status: visitor.status,
          cacheStatus: visitor.cacheStatus,
          cacheControl: visitor.cacheControl,
          sameFile: visitor.body.equals(INTER_SUBSET),
        };
      }),
      ["MISS", "HIT", "HIT", "HIT"].map((cacheStatus) => {
        return {
          status: 200,
          cacheStatus,
          cacheControl: IMMUTABLE,
          sameFile: true,
        };
      }),
    );
    assert.equal(app.reached(address).length, 1);
  },
);

test(
  "Vazirmatn: nginx keeps one copy for OneUptime's host and every status page's domain, a year and immutable (#12653)",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address =
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.0123456789.woff2";

    const visitors = [
      // A reader of an Arabic status page on its own domain, then OneUptime's
      // sign-in page and Dashboard: one file, one copy.
      await fetchFile(nginx.port, CUSTOM_DOMAIN, address),
      await fetchFile(nginx.port, ONEUPTIME_HOST, address),
      await fetchFile(nginx.port, ONEUPTIME_HOST, address),
      await fetchFile(nginx.port, "status.another.example", address),
    ];

    assert.deepEqual(
      visitors.map((visitor) => {
        return {
          status: visitor.status,
          cacheStatus: visitor.cacheStatus,
          cacheControl: visitor.cacheControl,
          sameFile: visitor.body.equals(ARABIC_SCRIPT_FONT),
        };
      }),
      ["MISS", "HIT", "HIT", "HIT"].map((cacheStatus) => {
        return {
          status: 200,
          cacheStatus,
          cacheControl: IMMUTABLE,
          sameFile: true,
        };
      }),
    );
    assert.equal(app.reached(address).length, 1);
  },
);

test(
  "a name that is not a subset's is not kept: the source and a name without its hash reach the App every time",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const address of [
      "/oneuptime-assets/fonts/InterVariable.woff2",
      "/oneuptime-assets/fonts/inter/inter-latin.woff2",
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.woff2",
    ]) {
      for (let visit = 0; visit < 2; visit++) {
        const visitor = await fetchFile(nginx.port, ONEUPTIME_HOST, address);

        assert.equal(visitor.cacheStatus, undefined, address);
      }

      assert.equal(app.reached(address).length, 2, address);
    }
  },
);

test(
  "a chunk the App does not have is never kept: its 404 reaches every visitor from the App",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/missing-OLDBUILD.js";

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await fetchFile(nginx.port, ONEUPTIME_HOST, address);

      assert.equal(visitor.status, 404);
      assert.notEqual(visitor.cacheStatus, "HIT");
    }

    assert.equal(app.reached(address).length, 3);
  },
);

test(
  "the build's entry, Index.js, which is not hashed, is not kept: every visitor's request reaches the App",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page/dist/Index.js";

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await fetchFile(nginx.port, ONEUPTIME_HOST, address);

      assert.equal(visitor.status, 200);
      assert.equal(visitor.cacheStatus, undefined);
    }

    assert.equal(app.reached(address).length, 3);
  },
);

test(
  "the App stopped: the chunks, the runtime and the fonts nginx kept still load; a chunk it never kept is the 502 it was",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // An App and an nginx of this test's own, as it stops the App.
    const ownApp = await startApp();
    const ownNginx = await startNginx(ownApp);

    try {
      const kept = [
        ["/status-page/dist/chunk-WHILEDOWN.js", SCRIPT],
        ["/status-page/assets/js/tailwind-3.4.5.js", SCRIPT],
        ["/status-page/assets/fonts/inter-latin-400.woff2", FONT],
        [
          "/oneuptime-assets/fonts/inter/inter-latin.9876543210.woff2",
          INTER_SUBSET,
        ],
      ];

      for (const [address] of kept) {
        await fetchFile(ownNginx.port, ONEUPTIME_HOST, address);
      }

      await ownApp.close();

      for (const [address, file] of kept) {
        const visitor = await fetchFile(ownNginx.port, ONEUPTIME_HOST, address);

        assert.equal(visitor.status, 200, address);
        assert.equal(visitor.cacheStatus, "HIT", address);
        assert.ok(visitor.body.equals(file), address);
      }

      const neverKept = await fetchFile(
        ownNginx.port,
        ONEUPTIME_HOST,
        "/status-page/dist/chunk-NEVERKEPT.js",
      );

      assert.equal(neverKept.status, 502);
    } finally {
      await ownNginx.stop();
      await ownApp.close();
    }
  },
);

/*
 * Every test that starts nginx, or runs nginx -t, on the rendered template
 * writes it through defaultConfInPrefix (RealNginx.js). nginx makes a cache's
 * folder when it starts, but not the folders above it, and a runner's nginx
 * has no /var/cache/nginx: when this cache came in, every such test that did
 * not move it failed on the runner ("mkdir() /var/cache/nginx/static
 * failed", the 18.4.0 release branch).
 */
test("the template's caches and logs all move into a test's prefix", () => {
  const prefix = path.join(os.tmpdir(), "oneuptime-prefix-check");
  const moved = defaultConfInPrefix(readTemplate(), prefix);

  assert.ok(
    moved.includes(`proxy_cache_path ${prefix}/static-asset-cache `),
    "the static asset cache moves to the folder its suite looks for",
  );
  assert.ok(
    moved.includes(`proxy_cache_path ${prefix}/status-page-cache `),
    "the status page micro-cache moves to the folder its suite looks for",
  );
  assert.doesNotMatch(moved, /\/var\/cache\/nginx\//);
  assert.doesNotMatch(moved, /\/var\/log\/nginx\//);
});

test("a cache the template adds later moves into the prefix too, under its own folder's name", () => {
  const prefix = "/tmp/oneuptime-nginx-check";

  assert.equal(
    defaultConfInPrefix(
      [
        "proxy_cache_path /var/cache/nginx/static levels=1:2 keys_zone=a:1m;",
        "proxy_cache_path /var/cache/nginx/new-one levels=1:2 keys_zone=b:1m;",
        "access_log /var/log/nginx/access.log main;",
      ].join("\n"),
      prefix,
    ),
    [
      `proxy_cache_path ${prefix}/static-asset-cache levels=1:2 keys_zone=a:1m;`,
      `proxy_cache_path ${prefix}/new-one-cache levels=1:2 keys_zone=b:1m;`,
      `access_log ${prefix}/logs/access.log main;`,
    ].join("\n"),
  );
});
