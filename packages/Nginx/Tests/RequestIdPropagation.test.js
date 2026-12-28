/**
 * One id for a request, from the ingress to the app (#12828).
 *
 * The ingress's access log named no request, and the app made a new id for
 * every request whatever it came with, so a 502 or a 504 the ingress
 * answered could not be tied to the app's lines of the same request. Now
 * the ingress keeps a caller's X-Request-Id when it is well formed, or
 * makes one ($request_id), writes it at the end of the access line as
 * req=..., and sends it to the app in X-Request-Id; the app keeps it
 * (packages/Common/Server/Middleware/RequestId.ts), answers with it, and
 * every line it logs for the request carries its first eight hex digits:
 * the reference a failure's answer names. One search for the reference
 * finds both.
 *
 * Well formed is the same pattern on both sides, so an id the ingress
 * passes on is never replaced by the app: these hold nginx.conf's map to
 * RequestId.ts's WELL_FORMED_REQUEST_ID_PATTERN, every location that
 * proxies to an upstream to sending the id, and - in a real nginx, where
 * there is one - what reaches the app and the access line.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  readNginxConf,
  readTemplate,
  stripComments,
} = require("./NginxConfigParser");
const { nginxSkipReason, startNginx, wait } = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const REQUEST_ID_SOURCE = path.resolve(
  NGINX_DIRECTORY,
  "..",
  "..",
  "rust",
  "crates",
  "ou-frontend-host",
  "src",
  "ingress.rs",
);

const ONEUPTIME_HOST = "oneuptime.example.com";

const SEND_REQUEST_ID = "proxy_set_header X-Request-Id $oneuptime_request_id;";
const HIDE_KEPT_REQUEST_ID = "proxy_hide_header X-Request-Id;";
const ANSWER_REQUEST_ID =
  "add_header X-Request-Id $oneuptime_request_id always;";

// The pattern the Rust app keeps an id by, as ou-frontend-host's ingress.rs validates it.
function appPattern() {
  const source = fs.readFileSync(REQUEST_ID_SOURCE, "utf8");
  const match =
    /\/\/\/\s*Validates an inbound `X-Request-Id` against `([^`]+)`\./.exec(
      source,
    );

  assert.ok(
    match,
    "ou-frontend-host/src/ingress.rs names no X-Request-Id validation pattern",
  );
  // Hold the implementation to the documented bounds and character classes.
  assert.ok(
    source.includes("if bytes.len() < 8 || bytes.len() > 128"),
    "is_valid_request_id length bounds drifted",
  );
  assert.ok(
    source.includes("bytes[..8].iter().all(u8::is_ascii_hexdigit)"),
    "is_valid_request_id hex prefix check drifted",
  );
  assert.ok(
    source.includes(
      "b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')",
    ),
    "is_valid_request_id tail character class drifted",
  );

  return match[1];
}

// The lines of the map that sets $oneuptime_request_id, comments left out.
function requestIdMap() {
  const match =
    /^\s*map \$http_x_request_id \$oneuptime_request_id \{\n([\s\S]*?)^\s*\}/m.exec(
      stripComments(readNginxConf()),
    );

  assert.ok(match, "nginx.conf has no map for $oneuptime_request_id");

  return match[1]
    .split("\n")
    .map((line) => {
      return line.trim().replace(/\s+/g, " ");
    })
    .filter((line) => {
      return line !== "";
    });
}

test("the ingress keeps the ids the app keeps, character for character, and makes one for any other", () => {
  assert.deepEqual(requestIdMap(), [
    `"~${appPattern()}" $http_x_request_id;`,
    "default $request_id;",
  ]);
});

test("the pattern takes the ids the ingresses make and replaces anything that could forge a field of a line", () => {
  const wellFormed = new RegExp(appPattern());

  for (const id of [
    // nginx's $request_id, and ingress-nginx's.
    "3f2a9c41b07e4d6f8a1b2c3d4e5f6a7b",
    // A UUID, as the app makes one.
    "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
    // The longest kept: eight hex digits and 120 more.
    `1a2b3c4d${"a".repeat(120)}`,
  ]) {
    assert.ok(wellFormed.test(id), id);
  }

  for (const id of [
    "",
    "1a2b3c4",
    "request-1",
    "1a2b3c4d x",
    '1a2b3c4d" us="200',
    "1a2b3c4d\tx",
    "1a2b3c4d, 5e6f7a8b",
    `1a2b3c4d${"a".repeat(121)}`,
  ]) {
    assert.ok(!wellFormed.test(id), JSON.stringify(id));
  }
});

test("every access line ends with the request's id", () => {
  const match = stripComments(readNginxConf()).match(
    /log_format\s+main\s+([\s\S]*?);/,
  );

  assert.ok(match, "log_format main missing in nginx.conf");
  assert.match(match[1], /'req=\$oneuptime_request_id'$/);
});

test("every location that proxies to an upstream sends the id to it", () => {
  let proxying = 0;

  for (const server of getServerBlocks(readTemplate())) {
    for (const location of getLocationBlocks(server.body)) {
      if (getDirectives(location.body, "proxy_pass").length === 0) {
        continue;
      }

      proxying++;

      assert.ok(
        getDirectives(location.body, "proxy_set_header").includes(
          SEND_REQUEST_ID,
        ),
        `location ${location.spec} does not send the request's id`,
      );
    }
  }

  // Every one of the template's HTTP proxies, which a count keeps honest.
  assert.ok(proxying >= 100, `only ${proxying} proxying locations were read`);
});

/*
 * nginx keeps some answers - the frontends' files, a public status page's
 * reads - with the headers the app sent, its X-Request-Id among them. Every
 * visitor after the first would be told the first visitor's id, which names
 * none of their own lines.
 */
test("every location that keeps answers names the request it answers, not the one that filled the cache", () => {
  let keeping = 0;

  for (const server of getServerBlocks(readTemplate())) {
    for (const location of getLocationBlocks(server.body)) {
      const keeps = getDirectives(location.body, "proxy_cache").some(
        (directive) => {
          return directive !== "proxy_cache off;";
        },
      );

      if (!keeps) {
        continue;
      }

      keeping++;

      assert.ok(
        getDirectives(location.body, "proxy_hide_header").includes(
          HIDE_KEPT_REQUEST_ID,
        ),
        `location ${location.spec} answers with the id of the request that filled its cache`,
      );
      assert.ok(
        getDirectives(location.body, "add_header").includes(ANSWER_REQUEST_ID),
        `location ${location.spec} does not answer with the request's id`,
      );
    }
  }

  // The frontends' files and the status page reads, in every server block.
  assert.ok(keeping >= 12, `only ${keeping} caching locations were read`);
});

// A stock install's container environment, IPv4 only, in front of `appPort`.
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
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
  };
}

/*
 * The app, on loopback: it notes the id each request came with, by its
 * path, and answers with it in X-Request-Id, as RequestId does.
 */
async function startApp() {
  const received = new Map();

  const server = http.createServer((request, response) => {
    const id = request.headers["x-request-id"];
    received.set(request.url, id);

    response.writeHead(200, {
      "Content-Type": "application/json",
      ...(id ? { "X-Request-Id": id } : {}),
    });
    response.end("{}");
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    received: (address) => {
      return received.get(address);
    },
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
 * A GET of `address` through the ingress: its status, the id it answered
 * with, and whether nginx answered from what it keeps.
 */
function read(port, address, headers = {}) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        method: "GET",
        path: address,
        headers: { Host: ONEUPTIME_HOST, ...headers },
      },
      (response) => {
        response.resume();
        response.on("end", () => {
          resolve({
            status: response.statusCode,
            requestId: response.headers["x-request-id"],
            cacheStatus: response.headers["x-cache-status"],
          });
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

/*
 * The access line of the request for `address`: the log is buffered
 * (buffer=64k flush=10s), so nginx is asked to reopen it, which writes out
 * what it holds.
 */
async function accessLineOf(nginx, address) {
  const file = path.join(nginx.prefix, "logs", "access.log");
  const deadline = Date.now() + 10000;

  while (Date.now() < deadline) {
    nginx.process.kill("SIGUSR1");
    await wait(200);

    const line = (fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "")
      .split("\n")
      .find((candidate) => {
        return candidate.includes(`"GET ${address} HTTP/1.1"`);
      });

    if (line) {
      return line;
    }
  }

  assert.fail(`no access line for ${address}`);
}

// The id an access line names: its last field, req=...
function idOfLine(line) {
  const match = / req=(\S+)$/.exec(line);

  assert.ok(match, `the access line names no request id: ${line}`);

  return match[1];
}

let app = null;
let nginx = null;

test.before(async () => {
  if (nginxSkipReason) {
    return;
  }

  app = await startApp();
  nginx = await startNginx(containerEnvironment(app.port));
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
  "a well-formed X-Request-Id reaches the app as it came, comes back to the caller and ends the access line",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const id = "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d";
    const address = "/api/request-id/kept";

    const answer = await read(nginx.port, address, { "X-Request-Id": id });

    assert.equal(answer.status, 200);
    assert.equal(app.received(address), id);
    assert.equal(answer.requestId, id);
    assert.equal(idOfLine(await accessLineOf(nginx, address)), id);
  },
);

test(
  "a request with no id gets the one nginx makes, which the app and the access line share",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const address = "/api/request-id/made";

    const answer = await read(nginx.port, address);

    const id = app.received(address);

    assert.equal(answer.status, 200);
    assert.match(id, /^[0-9a-f]{32}$/);
    assert.equal(answer.requestId, id);
    assert.equal(idOfLine(await accessLineOf(nginx, address)), id);
  },
);

test(
  "an id that is not well formed is replaced, never passed on or written in the access line",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const refused = [
      "request-1",
      '1a2b3c4d" us="200',
      "1a2b3c4d x",
      `1a2b3c4d${"a".repeat(121)}`,
    ];

    for (const [index, sent] of refused.entries()) {
      const address = `/api/request-id/replaced-${index}`;

      await read(nginx.port, address, { "X-Request-Id": sent });

      const id = app.received(address);
      const line = await accessLineOf(nginx, address);

      assert.match(id, /^[0-9a-f]{32}$/, JSON.stringify(sent));
      assert.equal(idOfLine(line), id);
      assert.ok(!line.includes(sent), line);
    }
  },
);

test(
  "a 502 the ingress answers for an app that is not there names the request's id too",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // An nginx of this test's own, in front of a port nothing listens on.
    const [closedPort] = await reservePorts(1);
    const ownNginx = await startNginx(containerEnvironment(closedPort));

    try {
      const id = "9f8e7d6c-0000-4000-8000-000000000000";
      const address = "/api/request-id/app-down";

      const answer = await read(ownNginx.port, address, {
        "X-Request-Id": id,
      });

      assert.equal(answer.status, 502);

      const line = await accessLineOf(ownNginx, address);

      assert.match(line, /" 502 /);
      assert.equal(idOfLine(line), id);
    } finally {
      await ownNginx.stop();
    }
  },
);

test(
  "an answer nginx kept names the id of the request it answers, never the first visitor's",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // An app whose answers any cache may keep for a minute.
    const keptApp = http.createServer((request, response) => {
      const id = request.headers["x-request-id"];

      response.writeHead(200, {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "public, max-age=60, s-maxage=60",
        ...(id ? { "X-Request-Id": id } : {}),
      });
      response.end("kept");
    });

    await new Promise((resolve) => {
      keptApp.listen(0, "127.0.0.1", resolve);
    });

    // An nginx of this test's own, the status page micro-cache on.
    const ownNginx = await startNginx({
      ...containerEnvironment(keptApp.address().port),
      NGINX_STATUS_PAGE_PROXY_CACHE: "true",
    });

    try {
      for (const address of [
        "/status-page-api/overview/request-id-kept",
        "/dashboard/dist/chunk-REQUESTID.js",
        "/dashboard/assets/js/tailwind-3.4.17.js",
        "/oneuptime-assets/fonts/inter/inter-latin.0a1b2c3d4e.woff2",
      ]) {
        const first = await read(ownNginx.port, address, {
          "X-Request-Id": "1a2b3c4d-0000-4000-8000-000000000001",
        });
        const second = await read(ownNginx.port, address, {
          "X-Request-Id": "5e6f7a8b-0000-4000-8000-000000000002",
        });

        assert.equal(first.status, 200, address);
        assert.equal(first.cacheStatus, "MISS", address);
        assert.equal(
          first.requestId,
          "1a2b3c4d-0000-4000-8000-000000000001",
          address,
        );
        assert.equal(second.cacheStatus, "HIT", address);
        assert.equal(
          second.requestId,
          "5e6f7a8b-0000-4000-8000-000000000002",
          address,
        );
      }
    } finally {
      await ownNginx.stop();
      await new Promise((resolve) => {
        keptApp.close(() => {
          resolve();
        });
        keptApp.closeAllConnections();
      });
    }
  },
);
