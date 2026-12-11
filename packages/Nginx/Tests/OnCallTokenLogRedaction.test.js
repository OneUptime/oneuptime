/**
 * Keep signed on-call page tokens (pageToken, token) out of ingress logs.
 *
 * On-call notification links carry a signed JWT in their query string:
 *   - /api/user-notification-log-timeline/acknowledge-page/<id>?pageToken=...
 *   - /api/user-notification-log-timeline/acknowledge/<id>?pageToken=...
 *   - /api/user-notification-log-timeline/pass-on-page/<id>?pageToken=...
 *   - /api/user-notification-log-timeline/call/gather-input/<id>?token=...
 *   - /api/custom-notification-channel/page/<id>/<action>?token=...
 *
 * Two layers in the ingress keep those JWTs out of access and error logs:
 *   1. The credential-in-URL location in default.conf.template disables
 *      access_log, silences error_log below crit, and disables temp-file
 *      spools for those routes across every server block.
 *   2. nginx.conf maps $http_referer to $oneuptime_logged_referer and strips
 *      any query string carrying pageToken= or token= before writing
 *      log_format main, so even a client that ignores Referrer-Policy cannot
 *      leak the token into another route's access line (static assets,
 *      Dashboard links, etc.).
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const { readNginxConf, stripComments } = require("./NginxConfigParser");
const { nginxSkipReason, startNginx, wait } = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const ONEUPTIME_HOST = "oneuptime.example.com";

// Fake JWT shape (three base64url segments starting with eyJ).
const SAMPLE_JWT =
  "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJwdXJwb3NlIjoib24tY2FsbC1wYWdlIn0.fakeSignatureValueForLogTest123456";

function loggedRefererMap() {
  const match =
    /^\s*map \$http_referer \$oneuptime_logged_referer \{\n([\s\S]*?)^\s*\}/m.exec(
      stripComments(readNginxConf()),
    );

  assert.ok(match, "nginx.conf has no map for $oneuptime_logged_referer");

  return match[1]
    .split("\n")
    .map((line) => {
      return line.trim().replace(/\s+/g, " ");
    })
    .filter((line) => {
      return line !== "";
    });
}

function refererMapRegex() {
  const lines = loggedRefererMap();
  const ruleLine = lines.find((line) => {
    return line.startsWith('"~');
  });

  assert.ok(ruleLine, "expected a regex rule in $oneuptime_logged_referer map");

  const match =
    /^"~(\*)?([^"]+)"\s+"\$oneuptime_referer_base\?\[REDACTED\]";$/.exec(
      ruleLine,
    );

  assert.ok(
    match,
    `unexpected $oneuptime_logged_referer rule shape: ${ruleLine}`,
  );

  return new RegExp(match[2], match[1] ? "i" : "");
}

// ---------------------------------------------------------------------------
// Static tests (always run)
// ---------------------------------------------------------------------------

test("nginx.conf sanitizes sensitive query strings in Referer before logging", () => {
  const lines = loggedRefererMap();

  assert.equal(lines.length, 2);
  assert.ok(lines.includes("default $http_referer;"));

  const logFormatMatch = stripComments(readNginxConf()).match(
    /log_format\s+main\s+([\s\S]*?);/,
  );

  assert.ok(logFormatMatch, "log_format main missing in nginx.conf");
  assert.ok(
    logFormatMatch[1].includes('"$oneuptime_logged_referer"'),
    'log_format main must log "$oneuptime_logged_referer" instead of raw "$http_referer"',
  );
  assert.ok(
    !logFormatMatch[1].includes("$http_referer"),
    "log_format main must not write raw $http_referer",
  );
});

test("the Referer sanitization regex catches pageToken and token query parameters and leaves ordinary Referers alone", () => {
  const pattern = refererMapRegex();

  for (const [referer, expectedBase] of [
    [
      `https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`,
      "https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    ],
    [
      `https://oneuptime.example.com/api/user-notification-log-timeline/pass-on-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?foo=1&pageToken=${SAMPLE_JWT}`,
      "https://oneuptime.example.com/api/user-notification-log-timeline/pass-on-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    ],
    [
      `https://oneuptime.example.com/accounts/register?email=alice@example.com&token=${SAMPLE_JWT}`,
      "https://oneuptime.example.com/accounts/register",
    ],
    [
      `https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/123?PAGETOKEN=${SAMPLE_JWT}`,
      "https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/123",
    ],
  ]) {
    const match = pattern.exec(referer);

    assert.ok(match, `expected Referer to be redacted: ${referer}`);
    assert.equal(match.groups.oneuptime_referer_base, expectedBase);
  }

  for (const referer of [
    "",
    "https://oneuptime.example.com/dashboard/incidents",
    "https://oneuptime.example.com/dashboard/incidents?page=2&sort=desc",
    "https://oneuptime.example.com/dashboard/logs?query=pageTokenName",
    "https://oneuptime.example.com/status-page/my-page?timezone=UTC",
  ]) {
    assert.equal(
      pattern.test(referer),
      false,
      `ordinary Referer must stay intact: ${referer}`,
    );
  }
});

// ---------------------------------------------------------------------------
// Real nginx tests (run in CI's ingress image job, skipped without nginx)
// ---------------------------------------------------------------------------

function requestNginx(port, address, headers = {}, method = "GET") {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        path: address,
        method,
        headers: { Host: ONEUPTIME_HOST, ...headers },
      },
      (res) => {
        res.resume();
        res.on("end", () => {
          resolve({ status: res.statusCode });
        });
      },
    );

    req.on("error", reject);
    req.end();
  });
}

// The logs nginx.conf names, in the prefix startNginx gives nginx.
function accessLogOf(nginx) {
  return path.join(nginx.prefix, "logs", "access.log");
}

function errorLogOf(nginx) {
  return path.join(nginx.prefix, "logs", "error.log");
}

function readLog(file) {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
}

/*
 * The log in `file` once `holds` is true of it, within 10 seconds. The
 * access log is buffered (buffer=64k flush=10s in nginx.conf), so nginx is
 * asked to reopen its logs each time, which writes out what it holds.
 */
async function logOnceItHolds(nginx, file, holds, description) {
  const deadline = Date.now() + 10000;

  while (Date.now() < deadline) {
    nginx.process.kill("SIGUSR1");
    await wait(200);

    const log = readLog(file);

    if (holds(log)) {
      return log;
    }
  }

  assert.fail(`${description}: ${readLog(file)}`);
}

// The access log once it has a line naming `marker`, and that line.
async function waitForAccessLine(nginx, marker) {
  const log = await logOnceItHolds(
    nginx,
    accessLogOf(nginx),
    (text) => {
      return text.includes(marker);
    },
    `no access line names ${marker}`,
  );

  return {
    log,
    line: log.split("\n").find((candidate) => {
      return candidate.includes(marker);
    }),
  };
}

/*
 * A stock install's container environment, IPv4 only, in front of the app
 * on `appPort`. Docker Compose, its quickstart and the Helm chart always give
 * the ingress NGINX_LISTEN_ADDRESS and NGINX_LISTEN_OPTIONS (empty unless
 * set), and run.sh exports NGINX_RESOLVER: without them the script leaves
 * ${NGINX_LISTEN_ADDRESS} in every listen, and nginx does not start (#13808).
 */
function containerEnvironment(appPort) {
  return {
    HOST: ONEUPTIME_HOST,
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(appPort),
    SERVER_INGEST_HOSTNAME: "127.0.0.1",
    INGEST_PORT: String(appPort),
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    HOME_PORT: String(appPort),
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    // No IPv6 twin on [::]:7849, which every nginx started here would share.
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    NGINX_UPSTREAM_KEEPALIVE: "false",
    NGINX_STATUS_PAGE_PROXY_CACHE: "false",
  };
}

let app;
let nginx;

test.before(async () => {
  if (nginxSkipReason) {
    return;
  }

  app = http.createServer((req, res) => {
    res.writeHead(200, { "Content-Type": "text/plain" });
    res.end("ok");
  });

  await new Promise((resolve) => {
    app.listen(0, "127.0.0.1", resolve);
  });

  nginx = await startNginx(containerEnvironment(app.address().port));
});

test.after(async () => {
  if (nginx) {
    await nginx.stop();
  }

  if (app) {
    await new Promise((resolve) => {
      app.close(() => {
        resolve();
      });
      app.closeAllConnections();
    });
  }
});

test(
  "on-call tokenized routes proxy cleanly without writing pageToken or token to access.log",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const tokenizedRequests = [
      {
        method: "GET",
        path: `/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`,
      },
      {
        method: "GET",
        path: `/api/user-notification-log-timeline/acknowledge/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`,
      },
      {
        method: "GET",
        path: `/api/user-notification-log-timeline/pass-on-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`,
      },
      {
        method: "POST",
        path: `/api/user-notification-log-timeline/call/gather-input/7e98eb9a-c886-445b-bd95-1fd85bbf9125?token=${SAMPLE_JWT}`,
      },
      {
        method: "POST",
        path: `/api/custom-notification-channel/page/7e98eb9a-c886-445b-bd95-1fd85bbf9125/acknowledge?token=${SAMPLE_JWT}`,
      },
    ];

    for (const item of tokenizedRequests) {
      const answer = await requestNginx(nginx.port, item.path, {}, item.method);
      assert.equal(answer.status, 200, item.path);
    }

    // Send a normal logged sentinel after them and wait for nginx to flush it,
    // proving the log is live and none of the tokenized requests were logged.
    const sentinel =
      "/api/user-notification-log-timeline/get-list?sentinel=flush-check";
    const sentinelAnswer = await requestNginx(nginx.port, sentinel);
    assert.equal(sentinelAnswer.status, 200);

    const { log: accessLog } = await waitForAccessLine(
      nginx,
      "sentinel=flush-check",
    );

    assert.ok(!accessLog.includes(SAMPLE_JWT), accessLog);
    assert.ok(!accessLog.includes("acknowledge-page"), accessLog);
    assert.ok(!accessLog.includes("pass-on-page"), accessLog);
    assert.ok(!accessLog.includes("gather-input"), accessLog);
    assert.ok(
      !accessLog.includes("custom-notification-channel/page"),
      accessLog,
    );
  },
);

test(
  "upstream failures on tokenized on-call routes do not write pageToken to error.log",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const [closedPort] = await reservePorts(1);
    const downNginx = await startNginx(containerEnvironment(closedPort));

    try {
      const answer = await requestNginx(
        downNginx.port,
        `/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`,
      );
      assert.equal(answer.status, 502);

      // Trigger a normal 502 so error.log is flushed and verified live.
      const normalAnswer = await requestNginx(
        downNginx.port,
        "/api/error-log-sentinel",
      );
      assert.equal(normalAnswer.status, 502);

      const errorLog = await logOnceItHolds(
        downNginx,
        errorLogOf(downNginx),
        (text) => {
          return text.includes("/api/error-log-sentinel");
        },
        "the error log does not name /api/error-log-sentinel",
      );

      assert.ok(!errorLog.includes(SAMPLE_JWT), errorLog);
      assert.ok(!errorLog.includes("acknowledge-page"), errorLog);
    } finally {
      await downNginx.stop();
    }
  },
);

test(
  "Referer query strings carrying pageToken or token are redacted in access.log while normal Referers stay intact",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    const assetPath = "/api/referer-redaction-asset-check";
    const secretReferer = `https://${ONEUPTIME_HOST}/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?pageToken=${SAMPLE_JWT}`;

    const redactedAnswer = await requestNginx(nginx.port, assetPath, {
      Referer: secretReferer,
    });
    assert.equal(redactedAnswer.status, 200);

    const { line: redactedLine } = await waitForAccessLine(nginx, assetPath);
    assert.ok(!redactedLine.includes(SAMPLE_JWT), redactedLine);
    assert.ok(
      redactedLine.includes(
        `"https://${ONEUPTIME_HOST}/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125?[REDACTED]"`,
      ),
      redactedLine,
    );

    const normalPath = "/api/referer-normal-check";
    const normalReferer = `https://${ONEUPTIME_HOST}/dashboard/incidents?page=2`;

    const normalAnswer = await requestNginx(nginx.port, normalPath, {
      Referer: normalReferer,
    });
    assert.equal(normalAnswer.status, 200);

    const { line: normalLine } = await waitForAccessLine(nginx, normalPath);
    assert.ok(normalLine.includes(`"${normalReferer}"`), normalLine);
  },
);
