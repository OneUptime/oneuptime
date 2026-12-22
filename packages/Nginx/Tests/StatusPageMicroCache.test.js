/**
 * The status page micro-cache (NGINX_STATUS_PAGE_PROXY_CACHE=true), through
 * a real nginx: what it keeps of a status page's answers, and for how long.
 *
 * The app decides what may be kept: an answer for a page that is open to
 * everyone carries a public Cache-Control (max-age, s-maxage and
 * stale-while-revalidate), any other - a private page, a page behind a
 * password or single sign-on, an IP allowlist - no-store. The micro-cache
 * keeps the first, never the second, keyed by the host and the address.
 *
 * Its locations served a kept answer stale while "updating"
 * (proxy_cache_use_stale updating, with proxy_cache_background_update). An
 * answer the app no longer lets anyone keep never replaces the stale copy,
 * so once a page was made private every request after its copy ran out was
 * served that copy - the page's public answer, to anyone, for as long as the
 * page kept being read (90 s and counting when measured, nginx 1.29) (#12391).
 * Now a copy is served stale only within the app's own
 * stale-while-revalidate, and after it the private answer reaches everyone.
 *
 * Since #12391 the app reads a page's lists and items with GET too, and
 * the overview with the visitor's zone in its address: each is kept like the
 * overview, one copy per zone; a tab still running the app from before
 * reads them with POST, which nginx never keeps.
 *
 * These run the real script and a real nginx at least as new as the shipped
 * image's, wherever there is one - the Nginx Test workflow's image job runs
 * them in the ingress image; the runner without nginx skips them. The app is
 * a stand-in on loopback whose answers each test sets.
 */

const assert = require("node:assert/strict");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  nginxSkipReason,
  startNginx: startRealNginx,
  wait,
} = require("./RealNginx");

// The hosts a status page is read on: one of its custom domains, and OneUptime's own.
const CUSTOM_DOMAIN = "status.acme.example";
const ONEUPTIME_HOST = "oneuptime.example.com";

// What a page open to everyone answers, shortened so a test runs in seconds.
const PUBLIC_SECONDS = { sMaxAge: 1, staleWhileRevalidate: 2 };
const PUBLIC_CACHE_CONTROL = `public, max-age=${PUBLIC_SECONDS.sMaxAge}, s-maxage=${PUBLIC_SECONDS.sMaxAge}, stale-while-revalidate=${PUBLIC_SECONDS.staleWhileRevalidate}`;

// What any other page answers (Response.setNoCacheHeaders).
const NO_STORE = "no-store, no-cache, must-revalidate";

// A stock install's container environment, the micro-cache on, IPv4 only.
function containerEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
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
    ...overrides,
  };
}

/*
 * The app, on loopback: each status page API path answers what `answers`
 * says for it - a page open to everyone unless a test says otherwise - and
 * every request that reaches it is counted, by path.
 */
async function startApp() {
  const answers = new Map();
  const reached = new Map();

  const server = http.createServer((request, response) => {
    const url = request.url || "/";
    reached.set(url, (reached.get(url) || 0) + 1);

    const answer = answers.get(url) || {
      body: `public answer for ${request.headers.host} ${url}`,
      cacheControl: PUBLIC_CACHE_CONTROL,
    };

    // A cacheControl of null: the app says nothing about keeping the answer.
    response.writeHead(answer.status || 200, {
      "Content-Type": "application/json",
      ...(answer.cacheControl === null
        ? {}
        : { "Cache-Control": answer.cacheControl }),
    });
    response.end(JSON.stringify({ answer: answer.body }));
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    answers,
    reached: (url) => {
      return reached.get(url) || 0;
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

/*
 * A real nginx on the rendered config (RealNginx.js), the micro-cache's
 * folder in its temporary prefix, in front of `app`.
 */
function startNginx(app) {
  return startRealNginx(containerEnvironment({ APP_PORT: String(app.port) }), {
    checkRendered: (rendered, prefix) => {
      assert.ok(
        rendered.includes(`proxy_cache_path ${prefix}/status-page-cache `),
        "the micro-cache is rendered",
      );
    },
  });
}

/*
 * A visitor's request for `address` on `host`, a GET unless `method` says
 * otherwise: what they were served, and whether from the cache.
 */
function read(port, host, address, headers = {}, method = "GET") {
  return new Promise((resolve, reject) => {
    const requestBody = method === "GET" ? undefined : "{}";
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        method,
        path: address,
        headers: {
          Host: host,
          ...(requestBody
            ? {
                "Content-Type": "application/json",
                "Content-Length": Buffer.byteLength(requestBody),
              }
            : {}),
          ...headers,
        },
      },
      (response) => {
        let body = "";
        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          body += chunk;
        });
        response.on("end", () => {
          const isTheApps = String(response.headers["content-type"]).startsWith(
            "application/json",
          );

          resolve({
            status: response.statusCode,
            answer: body && isTheApps ? JSON.parse(body).answer : undefined,
            cacheStatus: response.headers["x-cache-status"],
          });
        });
      },
    );

    request.on("error", reject);
    request.end(requestBody);
  });
}

// One app and one nginx for every test: each test reads paths of its own.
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

// A page's address, under the app's /api/status-page as nginx sends it.
function appPathOf(address) {
  return address.replace(/^\/status-page-api\//, "/api/status-page/");
}

test(
  "a page open to everyone: the second visitor is served its answer by nginx, not the app",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/overview/kept-for-everyone";

    const first = await read(nginx.port, CUSTOM_DOMAIN, address);
    const second = await read(nginx.port, CUSTOM_DOMAIN, address);

    assert.equal(first.status, 200);
    assert.equal(first.cacheStatus, "MISS");
    assert.equal(second.cacheStatus, "HIT");
    assert.equal(second.answer, first.answer);
    assert.equal(app.reached(appPathOf(address)), 1);
  },
);

test(
  "a page that is not open to everyone (no-store): nginx keeps none of its answers, every request reaches the app",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/overview/private-page";
    app.answers.set(appPathOf(address), {
      body: "a private page's overview",
      cacheControl: NO_STORE,
    });

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await read(nginx.port, CUSTOM_DOMAIN, address);

      assert.equal(visitor.answer, "a private page's overview");
      assert.notEqual(visitor.cacheStatus, "HIT");
    }

    assert.equal(app.reached(appPathOf(address)), 3);
  },
);

test(
  "a page made private while nginx keeps its answer: the public answer at most until its stale-while-revalidate runs out, then the private one, and never the public one again",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/overview/made-private";

    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
      "MISS",
    );
    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
      "HIT",
    );

    // The page is made private: from now on the app answers no-store.
    const madePrivateAt = Date.now();
    app.answers.set(appPathOf(address), {
      body: "made private",
      cacheControl: NO_STORE,
    });

    // The copy is good for s-maxage, then stale for stale-while-revalidate.
    const allowedMs =
      (PUBLIC_SECONDS.sMaxAge + PUBLIC_SECONDS.staleWhileRevalidate) * 1000 +
      1500;
    const served = [];

    while (Date.now() - madePrivateAt < allowedMs + 2000) {
      const visitor = await read(nginx.port, CUSTOM_DOMAIN, address);
      served.push({
        afterMs: Date.now() - madePrivateAt,
        answer: visitor.answer,
        cacheStatus: visitor.cacheStatus,
      });
      await wait(100);
    }

    const firstPrivate = served.findIndex((visit) => {
      return visit.answer === "made private";
    });

    assert.ok(
      firstPrivate >= 0,
      `the private answer never reached a visitor: ${JSON.stringify(served.slice(-3))}`,
    );
    assert.ok(
      served[firstPrivate].afterMs <= allowedMs,
      `the public answer was served ${served[firstPrivate].afterMs} ms after the page was made private`,
    );

    // Once the private answer is out, the public one is never served again.
    for (const visit of served.slice(firstPrivate)) {
      assert.equal(visit.answer, "made private", JSON.stringify(visit));
    }
  },
);

/*
 * nginx keeps only what the app says any cache may keep: the micro-cache's
 * locations have no proxy_cache_valid of their own. With one (200 10s),
 * an answer the app said nothing about was kept for every visitor of the
 * address for ten seconds - whatever it held, and whoever it was for. Every
 * answer the app means to be kept says so (a public Cache-Control); every
 * other one is no-store; one that says neither is a route that forgot, and
 * is kept for no one (#12129).
 */
test(
  "an answer the app says nothing about (no Cache-Control): nginx keeps it for no one, every request reaches the app",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/overview/says-nothing";
    app.answers.set(appPathOf(address), {
      body: "an answer nobody said may be kept",
      cacheControl: null,
    });

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await read(nginx.port, CUSTOM_DOMAIN, address);

      assert.equal(visitor.status, 200);
      assert.equal(visitor.answer, "an answer nobody said may be kept");
      assert.notEqual(visitor.cacheStatus, "HIT");
    }

    assert.equal(app.reached(appPathOf(address)), 3);
  },
);

test(
  "a request with an Authorization header is never answered from the cache, nor kept",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/overview/with-authorization";

    await read(nginx.port, CUSTOM_DOMAIN, address);
    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
      "HIT",
    );

    const authorized = await read(nginx.port, CUSTOM_DOMAIN, address, {
      Authorization: "Bearer a-reader's-key",
    });

    assert.equal(authorized.cacheStatus, "BYPASS");
    assert.equal(app.reached(appPathOf(address)), 2);
  },
);

test(
  "a page's answer on its custom domain and on OneUptime's host are kept apart",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/master-page/one-page-two-hosts";

    const onItsDomain = await read(nginx.port, CUSTOM_DOMAIN, address);
    const onOneUptime = await read(nginx.port, ONEUPTIME_HOST, address);

    assert.equal(onItsDomain.cacheStatus, "MISS");
    assert.equal(onOneUptime.cacheStatus, "MISS");
    assert.match(onItsDomain.answer, new RegExp(`for ${CUSTOM_DOMAIN} `));
    assert.match(onOneUptime.answer, new RegExp(`for ${ONEUPTIME_HOST} `));

    assert.equal(
      (await read(nginx.port, ONEUPTIME_HOST, address)).answer,
      onOneUptime.answer,
    );
    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).answer,
      onItsDomain.answer,
    );
  },
);

// What the app reads of a page's tabs with GET since #12391: each list, and an item of each.
const LISTS_AND_ITEMS = [
  "incidents/lists-page",
  "incidents/lists-page/an-incident",
  "episodes/lists-page",
  "episodes/lists-page/an-episode",
  "announcements/lists-page",
  "announcements/lists-page/an-announcement",
  "scheduled-maintenance-events/lists-page",
  "scheduled-maintenance-events/lists-page/an-event",
].map((route) => {
  return `/status-page-api/${route}`;
});

test(
  "a page open to everyone: each list and item its tabs read with GET is served to the second visitor by nginx, not the app",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const address of LISTS_AND_ITEMS) {
      const first = await read(nginx.port, CUSTOM_DOMAIN, address);
      const second = await read(nginx.port, CUSTOM_DOMAIN, address);

      assert.deepEqual(
        {
          address,
          status: first.status,
          first: first.cacheStatus,
          second: second.cacheStatus,
          sameAnswer: second.answer === first.answer,
          reachedTheApp: app.reached(appPathOf(address)),
        },
        {
          address,
          status: 200,
          first: "MISS",
          second: "HIT",
          sameAnswer: true,
          reachedTheApp: 1,
        },
      );
    }
  },
);

test(
  "a page that is not open to everyone (no-store): nginx keeps none of its lists and items",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const addresses = [
      "/status-page-api/incidents/private-lists-page",
      "/status-page-api/announcements/private-lists-page/an-announcement",
    ];

    for (const address of addresses) {
      app.answers.set(appPathOf(address), {
        body: "a private page's list",
        cacheControl: NO_STORE,
      });

      for (let visit = 0; visit < 3; visit++) {
        const visitor = await read(nginx.port, CUSTOM_DOMAIN, address);

        assert.equal(visitor.answer, "a private page's list");
        assert.notEqual(visitor.cacheStatus, "HIT", address);
      }

      assert.equal(app.reached(appPathOf(address)), 3, address);
    }
  },
);

test(
  "the overview read with the visitor's ?timezone=: one copy per page and zone",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const inBerlin =
      "/status-page-api/overview/zoned-page?timezone=Europe%2FBerlin";
    const inNewYork =
      "/status-page-api/overview/zoned-page?timezone=America%2FNew_York";

    const berlin = await read(nginx.port, CUSTOM_DOMAIN, inBerlin);
    const newYork = await read(nginx.port, CUSTOM_DOMAIN, inNewYork);

    assert.equal(berlin.cacheStatus, "MISS");
    assert.equal(newYork.cacheStatus, "MISS");
    assert.notEqual(berlin.answer, newYork.answer);

    const berlinAgain = await read(nginx.port, CUSTOM_DOMAIN, inBerlin);
    const newYorkAgain = await read(nginx.port, CUSTOM_DOMAIN, inNewYork);

    assert.equal(berlinAgain.cacheStatus, "HIT");
    assert.equal(berlinAgain.answer, berlin.answer);
    assert.equal(newYorkAgain.cacheStatus, "HIT");
    assert.equal(newYorkAgain.answer, newYork.answer);
    assert.equal(app.reached(appPathOf(inBerlin)), 1);
    assert.equal(app.reached(appPathOf(inNewYork)), 1);
  },
);

test(
  "a tab still running the app from before reads a list with POST: nginx keeps none of it, and every request reaches the app",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/incidents/read-with-post";

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await read(
        nginx.port,
        CUSTOM_DOMAIN,
        address,
        {},
        "POST",
      );

      assert.equal(visitor.status, 200);
      assert.notEqual(visitor.cacheStatus, "HIT");
    }

    assert.equal(app.reached(appPathOf(address)), 3);

    // Nothing the POSTs were answered with was kept for a GET either.
    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
      "MISS",
    );
  },
);

/*
 * The app fails, or stops, while nginx keeps a page's answer (#12394): its
 * locations serve the kept answer stale on an error, a timeout and a 5xx
 * (proxy_cache_use_stale), for as long as nginx keeps it - while visitors
 * read it, and up to five minutes after the last one (inactive=5m) - rather
 * than pass the failure on. Here past the answer's stale-while-revalidate,
 * where only the failure lets nginx serve it.
 */
const PAST_STALE_WHILE_REVALIDATE_MS =
  (PUBLIC_SECONDS.sMaxAge + PUBLIC_SECONDS.staleWhileRevalidate) * 1000 + 1000;

test(
  "the app fails (a 503 while it restarts or drowns): visitors are served the kept summary, not the failure",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/status-page-api/summary/app-failing";

    const first = await read(nginx.port, CUSTOM_DOMAIN, address);

    assert.equal(first.cacheStatus, "MISS");
    assert.equal(
      (await read(nginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
      "HIT",
    );

    app.answers.set(appPathOf(address), {
      status: 503,
      body: "the app is failing",
      cacheControl: NO_STORE,
    });
    await wait(PAST_STALE_WHILE_REVALIDATE_MS);

    for (let visit = 0; visit < 3; visit++) {
      const visitor = await read(nginx.port, CUSTOM_DOMAIN, address);

      assert.deepEqual(
        {
          status: visitor.status,
          cacheStatus: visitor.cacheStatus,
          answer: visitor.answer,
        },
        { status: 200, cacheStatus: "STALE", answer: first.answer },
      );
    }

    // nginx asked the app each time, and served the kept answer when it failed.
    assert.equal(app.reached(appPathOf(address)), 4);
  },
);

test(
  "the app is stopped: visitors are served the kept summary while it is down; a page nginx never kept is the 502 it was",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // An app and an nginx of this test's own, as it stops the app.
    const ownApp = await startApp();
    const ownNginx = await startNginx(ownApp);

    try {
      const address = "/status-page-api/summary/app-stopped";

      const first = await read(ownNginx.port, CUSTOM_DOMAIN, address);

      assert.equal(first.cacheStatus, "MISS");
      assert.equal(
        (await read(ownNginx.port, CUSTOM_DOMAIN, address)).cacheStatus,
        "HIT",
      );

      await ownApp.close();
      await wait(PAST_STALE_WHILE_REVALIDATE_MS);

      for (let visit = 0; visit < 3; visit++) {
        const visitor = await read(ownNginx.port, CUSTOM_DOMAIN, address);

        assert.deepEqual(
          {
            status: visitor.status,
            cacheStatus: visitor.cacheStatus,
            answer: visitor.answer,
          },
          { status: 200, cacheStatus: "STALE", answer: first.answer },
        );
      }

      const neverKept = await read(
        ownNginx.port,
        CUSTOM_DOMAIN,
        "/status-page-api/summary/never-kept",
      );

      assert.equal(neverKept.status, 502);
    } finally {
      await ownNginx.stop();
      await ownApp.close();
    }
  },
);
