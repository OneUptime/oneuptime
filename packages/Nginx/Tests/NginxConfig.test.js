/**
 * Tests for the ingress configuration itself.
 *
 * The nginx config has no code path a unit test can call, but the things it
 * gets wrong are expensive and silent: a compression level that quietly
 * defaults to 1, a Cache-Control that makes every page load re-download the
 * whole bundle, an unbuffered access log that costs a syscall per OTLP export.
 * These tests read default.conf.template and nginx.conf and assert on the
 * directives that carry those costs, plus the regressions each change could
 * introduce.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  readTemplate,
  readNginxConf,
  stripComments,
  getServerBlocks,
  getLocationBlocks,
  getDirectives,
  hasDirective,
  locationRegexSource,
  resolveLocation,
  withoutOtlpGrpcPort,
} = require("./NginxConfigParser");
const { readDemoAddresses } = require("./HomeShortAddresses");

// OneUptime's own server blocks: the OTLP over gRPC port's is not one (#12977).
const template = withoutOtlpGrpcPort(readTemplate());
const nginxConf = readNginxConf();

const serverBlocks = getServerBlocks(template);

// The third server block is the primary ingress ("localhost ingress", then
// HOST without its port); the first two are the status-page servers, the
// default servers of the plaintext port 7849 and the TLS port 7850.
const primaryServerBlock = serverBlocks.find((block) => {
  return /server_name\s+localhost\s+ingress/.test(block.body);
});

const INGEST_LOCATIONS = [
  "/telemetry",
  "/otlp",
  // The host collector's supervisor, from hosts installed before /telemetry.
  "/opamp/",
  "/kubernetes-cost",
  "/security-events",
  "/session-replay",
  "/pyroscope",
  "/source-maps",
  // An iOS app's dSYMs (#9922).
  "/dsyms",
  // OTLP over gRPC (issue #12032).
  "^~ /opentelemetry.proto.collector.",
  // Fluentd/Fluent Bit and HTTP syslog log ingest (issue #12032).
  "/fluentd/logs",
  "/syslog/v1/logs",
  // Splunk HEC's root paths (the compatible ingest endpoints, #6797).
  "/services/collector",
];

const IMMUTABLE_CACHE_CONTROL = "public, max-age=31536000, immutable";

/*
 * Every proxying location in the primary ingress now asks for HTTP/1.1
 * upstream; no exceptions remain (issue #12032 split and fixed the PWA
 * manifest/service-worker locations).
 */
const PROXY_HTTP_VERSION_EXCEPTIONS = [];

/*
 * The calendar feed location: the on-call feeds and the team's scheduled
 * maintenance calendar. The URL carries a bearer token
 * (/api/on-call-calendar/user/<token>/shifts.ics,
 * /api/scheduled-maintenance-calendar/project/<token>/maintenance.ics), so it
 * is the ONE place in
 * the shipped config where per-request access logging is switched off: an
 * access-log line there is a credential written to disk. Every server block
 * must carry it, because a calendar client can be pointed at any of the three
 * listeners, and every copy must be `access_log off` -- a copy that logs
 * defeats the purpose on that listener.
 */
const CALENDAR_FEED_LOCATION_SPEC =
  "~* ^/api/(on-call-calendar/(user|schedule|project)|scheduled-maintenance-calendar/project|blocklist-feed|user-notification-log-timeline/(acknowledge-page|acknowledge|pass-on-page|call/gather-input)|custom-notification-channel/page)/";

function findCalendarFeedLocation(serverBlock) {
  return getLocationBlocks(serverBlock.body).find((location) => {
    return location.spec === CALENDAR_FEED_LOCATION_SPEC;
  });
}

function isCalendarFeedLocation(location) {
  return location.spec === CALENDAR_FEED_LOCATION_SPEC;
}

// ---------------------------------------------------------------------------
// gzip
// ---------------------------------------------------------------------------

test("the template still has exactly three server blocks", () => {
  assert.equal(serverBlocks.length, 3);
  assert.ok(primaryServerBlock, "expected a 'localhost ingress' server block");
});

test("every status-page API ingress passes the browser-selected Host upstream", () => {
  /*
   * The master-page API uses the raw Host as a security boundary: custom
   * content is returned only when that host belongs to the requested status
   * page. Express's req.hostname may honor an untrusted X-Forwarded-Host when
   * proxy trust is enabled, so every public ingress must overwrite Host with
   * nginx's parsed $host before the request reaches the app.
   */
  for (const serverBlock of serverBlocks) {
    const statusPageApiLocation = getLocationBlocks(serverBlock.body).find(
      (location) => {
        return location.spec === "/status-page-api/";
      },
    );

    assert.ok(
      statusPageApiLocation,
      "every server block should route /status-page-api/",
    );
    assert.ok(
      getDirectives(statusPageApiLocation.body, "proxy_set_header").includes(
        "proxy_set_header Host $host;",
      ),
      "/status-page-api/ must replace the upstream Host with nginx's $host",
    );
  }
});

test("every server block that enables gzip also pins the compression level", () => {
  const gzipBlocks = serverBlocks.filter((block) => {
    return getDirectives(block.body, "gzip").includes("gzip on;");
  });

  assert.equal(gzipBlocks.length, 3);

  for (const block of gzipBlocks) {
    assert.deepEqual(getDirectives(block.body, "gzip_comp_level"), [
      "gzip_comp_level 5;",
    ]);
  }
});

test("every server block that enables gzip sends Vary: Accept-Encoding", () => {
  for (const block of serverBlocks) {
    assert.deepEqual(
      getDirectives(block.body, "gzip_vary"),
      ["gzip_vary on;"],
      "a shared cache can serve a gzipped body to a client that never negotiated one without gzip_vary",
    );
  }
});

test("gzip_proxied compresses proxied responses instead of only uncacheable ones", () => {
  for (const block of serverBlocks) {
    assert.deepEqual(getDirectives(block.body, "gzip_proxied"), [
      "gzip_proxied any;",
    ]);
  }

  // Comments are stripped first: the replacement is documented in a comment
  // that names the old value, and that prose must not count as a directive.
  assert.ok(
    !/no-cache\s+no-store\s+private\s+expired\s+auth/.test(
      stripComments(template),
    ),
    "the old restrictive gzip_proxied value must be gone from every server block",
  );
});

test("the gzip settings that were already correct are left alone", () => {
  for (const block of serverBlocks) {
    // Below ~1KB the gzip header costs more than the compression saves.
    assert.deepEqual(getDirectives(block.body, "gzip_min_length"), [
      "gzip_min_length 1000;",
    ]);

    const gzipTypes = getDirectives(block.body, "gzip_types");
    assert.equal(gzipTypes.length, 1);

    for (const mimeType of [
      "text/plain",
      "application/xml",
      "application/javascript",
      "text/javascript",
      "text/css",
      "application/json",
    ]) {
      assert.ok(gzipTypes[0].includes(mimeType), `gzip_types lost ${mimeType}`);
    }
  }
});

test("compression level stays at the measured knee, not the maximum", () => {
  // Level 6 buys another 2.9% over level 5 for roughly 50% more CPU, and 9
  // costs several times that for well under a percent. If someone raises this,
  // it should be a deliberate decision with new numbers, not a drive-by.
  assert.ok(
    !/gzip_comp_level\s+([6-9])\s*;/.test(template),
    "gzip_comp_level above 5 needs a fresh measurement, not a guess",
  );
});

// ---------------------------------------------------------------------------
// access_log buffering
// ---------------------------------------------------------------------------

test("nginx.conf declares exactly one global access_log, and it is buffered", () => {
  const globalAccessLogs = getDirectives(nginxConf, "access_log");

  assert.equal(globalAccessLogs.length, 1);

  const [directive] = globalAccessLogs;

  assert.ok(directive.includes("/var/log/nginx/access.log"), directive);
  assert.ok(
    /\bmain\b/.test(directive),
    "the buffered access_log must still use the 'main' log format",
  );
  assert.ok(directive.includes("buffer=64k"), directive);
  assert.ok(directive.includes("flush=10s"), directive);
});

test("the 'main' log format the access_log names is still defined", () => {
  assert.ok(/^\s*log_format\s+main\s/m.test(nginxConf));
});

test("every access_log in the ingress config uses identical buffer parameters", () => {
  // nginx refuses to start with "access_log ... already defined with
  // conflicting parameters" if two directives name one file with different
  // buffer/flush/gzip settings. Every directive writes to the same file, so
  // they must agree exactly.
  const allAccessLogs = [
    ...getDirectives(nginxConf, "access_log"),
    ...getDirectives(template, "access_log"),
  ];

  assert.ok(allAccessLogs.length > 1);

  for (const directive of allAccessLogs) {
    /*
     * `access_log off` names no file, so it cannot conflict with anything;
     * that it appears only where it is allowed to is asserted separately.
     */
    if (directive === "access_log off;") {
      continue;
    }

    assert.ok(
      directive.includes("/var/log/nginx/access.log"),
      `unexpected access_log target: ${directive}`,
    );
    assert.ok(
      directive.includes("buffer=64k") && directive.includes("flush=10s"),
      `access_log without the shared buffer parameters: ${directive}`,
    );
  }
});

test("access_log is switched off only where the URL is a credential", () => {
  // Per-request status and client IP at the ingress are how a tenant's 413s
  // and 429s get diagnosed. Ingest logging is operator-controllable, never
  // hard-disabled in the shipped config -- with exactly one exception: the
  // on-call calendar feed location, whose request line contains a bearer
  // token. Anywhere else, `access_log off` is a regression.
  assert.ok(
    !/^\s*access_log\s+off\s*;/m.test(nginxConf),
    "access_log off must not appear in nginx.conf",
  );

  const offDirectivesInTemplate = (
    stripComments(template).match(/^\s*access_log\s+off\s*;/gm) || []
  ).length;

  let offDirectivesInCalendarFeedLocations = 0;

  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      const offDirectives = getDirectives(location.body, "access_log").filter(
        (directive) => {
          return directive === "access_log off;";
        },
      );

      if (isCalendarFeedLocation(location)) {
        offDirectivesInCalendarFeedLocations += offDirectives.length;
        continue;
      }

      assert.deepEqual(
        offDirectives,
        [],
        `location ${location.spec} switches access logging off; only the calendar feed location may`,
      );
    }
  }

  assert.equal(
    offDirectivesInTemplate,
    offDirectivesInCalendarFeedLocations,
    "every access_log off in the template must sit inside a calendar feed location",
  );
  assert.equal(
    offDirectivesInCalendarFeedLocations,
    serverBlocks.length,
    "one access_log off per server block, no more and no fewer",
  );
});

// ---------------------------------------------------------------------------
// Operator-controllable ingest logging
// ---------------------------------------------------------------------------

test("each high-volume ingest location logs through the operator switch", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const ingestPath of INGEST_LOCATIONS) {
    const location = locations.find((candidate) => {
      return candidate.spec === ingestPath;
    });

    assert.ok(location, `missing location ${ingestPath}`);

    const accessLogs = getDirectives(location.body, "access_log");

    assert.equal(
      accessLogs.length,
      1,
      `${ingestPath} should declare exactly one access_log`,
    );
    assert.ok(
      accessLogs[0].includes("if=$ingest_access_log"),
      `${ingestPath}: ${accessLogs[0]}`,
    );
  }
});

test("the status-page servers' OTLP locations log through the same operator switch", () => {
  // They exist so OTLP under a Host the primary does not name takes the same
  // batch (GH#3978); an operator who turns ingest logging off must not still
  // get a line per batch from them.
  const statusPageServers = serverBlocks.filter((block) => {
    return block !== primaryServerBlock;
  });

  assert.equal(statusPageServers.length, 2);

  for (const serverBlock of statusPageServers) {
    for (const ingestPath of ["/otlp", "/telemetry"]) {
      const locations = getLocationBlocks(serverBlock.body).filter(
        (candidate) => {
          return candidate.spec === ingestPath;
        },
      );

      assert.equal(locations.length, 1, `one ${ingestPath} per server block`);
      assert.deepEqual(getDirectives(locations[0].body, "access_log"), [
        "access_log /var/log/nginx/access.log main buffer=64k flush=10s if=$ingest_access_log;",
      ]);
    }
  }
});

// ---------------------------------------------------------------------------
// Pyroscope ingest body size
// ---------------------------------------------------------------------------

/* "16M" -> bytes. nginx sizes are bytes, or k/K and m/M suffixed. */
function parseNginxSize(size) {
  const match = /^(\d+)([kKmM]?)$/.exec(size);
  assert.ok(match, `unparseable nginx size ${size}`);
  const multiplier = { "": 1, k: 1024, m: 1024 * 1024 }[match[2].toLowerCase()];
  return Number(match[1]) * multiplier;
}

function clientMaxBodySizeOf(locationSpec) {
  const location = getLocationBlocks(primaryServerBlock.body).find(
    (candidate) => {
      return candidate.spec === locationSpec;
    },
  );
  assert.ok(location, `missing location ${locationSpec}`);

  const directives = getDirectives(location.body, "client_max_body_size");
  assert.equal(
    directives.length,
    1,
    `${locationSpec} should set client_max_body_size exactly once`,
  );

  return parseNginxSize(/^client_max_body_size (\S+);$/.exec(directives[0])[1]);
}

test("/pyroscope accepts uncompressed .NET profile uploads", () => {
  // pyroscope-dotnet never gzips; nginx's 1M default 413'd busy pods, and
  // the SDK only logs that at Debug (GH#4037).
  assert.ok(
    clientMaxBodySizeOf("/pyroscope") >= 16 * 1024 * 1024,
    "/pyroscope must allow at least 16M",
  );
});

test("/pyroscope never allows more than the App will parse", () => {
  // The App's multipart and body-parser caps are 50 MiB; anything nginx
  // lets past that is buffered only to be refused.
  assert.ok(clientMaxBodySizeOf("/pyroscope") <= 50 * 1024 * 1024);
});

test("raising /pyroscope left /telemetry at its documented 4M", () => {
  assert.equal(clientMaxBodySizeOf("/telemetry"), 4 * 1024 * 1024);
});

test("OTLP ingest takes the same batch on /otlp, /telemetry and gRPC", () => {
  // /otlp was left on nginx's 1M default while /telemetry (the same OTLP
  // router) allowed 4M, so a collector pointed at /otlp got bare 413s
  // (GH#3978).
  const telemetry = clientMaxBodySizeOf("/telemetry");
  assert.equal(clientMaxBodySizeOf("/otlp"), telemetry);
  assert.equal(
    clientMaxBodySizeOf("^~ /opentelemetry.proto.collector."),
    telemetry,
  );
});

test("a heartbeat a probe forwards takes the same body as one sent to /heartbeat", () => {
  // A probe's incoming request ingress forwards the heartbeats it takes to
  // /incoming-request-ingest/incoming-request/<key>
  // (Probe/API/IncomingRequestIngress.ts). Left on nginx's 1M default, a
  // heartbeat the probe accepted would be refused here on its way in.
  assert.equal(
    clientMaxBodySizeOf("/incoming-request-ingest"),
    clientMaxBodySizeOf("/heartbeat"),
  );
  assert.equal(clientMaxBodySizeOf("/heartbeat"), 50 * 1024 * 1024);
});

test("a heartbeat address opened in a browser hands no cookies on", () => {
  // OneUptime keeps the headers of a request with the monitor it is for, and
  // shows them to its project. The address opened in the browser of somebody
  // who is signed in comes with their session.
  const locations = serverBlocks
    .flatMap((serverBlock) => {
      return getLocationBlocks(serverBlock.body);
    })
    .filter((location) => {
      return ["/heartbeat", "/incoming-request-ingest"].includes(location.spec);
    });
  assert.equal(locations.length, 4);

  for (const location of locations) {
    assert.ok(
      getDirectives(location.body, "proxy_set_header").includes(
        'proxy_set_header Cookie "";',
      ),
      `${location.spec} hands the sender's cookies on`,
    );
  }
});

test("ordinary locations are left on the inherited global access_log", () => {
  // The switch is scoped to ingest. If it leaks onto /api or /dashboard, an
  // operator turning ingest logging off would blind the whole ingress.
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const location of locations) {
    if (INGEST_LOCATIONS.includes(location.spec)) {
      continue;
    }

    // The one non-ingest location with its own access_log, and it is `off`;
    // asserted in the calendar feed section below.
    if (isCalendarFeedLocation(location)) {
      continue;
    }

    assert.deepEqual(
      getDirectives(location.body, "access_log"),
      [],
      `location ${location.spec} should not carry its own access_log`,
    );
  }
});

// ---------------------------------------------------------------------------
// On-call calendar feeds: token-in-URL, so no access log
// ---------------------------------------------------------------------------

test("every server block carries the calendar feed location", () => {
  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);

    assert.ok(
      location,
      "a server block without the calendar feed location writes every feed token it proxies to the access log",
    );
  }

  const copies = serverBlocks.map(findCalendarFeedLocation).filter(Boolean);

  assert.equal(copies.length, serverBlocks.length);
});

test("the calendar feed location switches access logging off in every server block", () => {
  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);

    assert.deepEqual(
      getDirectives(location.body, "access_log"),
      ["access_log off;"],
      "the calendar feed location must carry exactly `access_log off`, not a file-naming directive and not nothing",
    );
  }
});

test("the calendar feed location keeps the token out of the error log too", () => {
  /*
   * `access_log off` is only half of it. nginx writes the full request line --
   * token included -- plus the client address to the ERROR log whenever the
   * upstream misbehaves: `connect() failed`, `upstream timed out` and
   * `upstream prematurely closed` are all [error], and nginx.conf sets
   * `error_log ... notice`, which includes them. Those are precisely the
   * conditions every polling calendar client meets during a rolling deploy or
   * an app restart, so without a location-level override the tokens end up on
   * disk anyway, defeating the block. `crit` keeps the file named (so a
   * genuine catastrophe is still reportable) while dropping every level that
   * carries a request line; /dev/null keeps even that off disk.
   */
  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);

    assert.deepEqual(
      getDirectives(location.body, "error_log"),
      ["error_log /dev/null crit;"],
      "the calendar feed location must lower its own error log; the inherited one records the token URL on every upstream failure",
    );
  }
});

test("the calendar feed location never spools a response to a temp file", () => {
  /*
   * A response larger than the proxy buffers (proxy_buffers 4 512k plus
   * proxy_buffer_size 256k) is written to a temporary file, and nginx logs
   * "an upstream response is buffered to a temporary file" at [warn] -- with
   * the request line, so again with the token. A project-wide feed near the
   * 5000-event cap is that large, and text/calendar is deliberately kept out
   * of gzip_types. `proxy_max_temp_file_size 0` turns temp-file buffering off:
   * nginx keeps what fits in memory and streams the rest.
   */
  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);

    assert.deepEqual(
      getDirectives(location.body, "proxy_max_temp_file_size"),
      ["proxy_max_temp_file_size 0;"],
      "without proxy_max_temp_file_size 0 a large feed logs its own URL at [warn]",
    );
  }
});

test("a location may silence its error log, a server block may not", () => {
  /*
   * The error log is how an operator diagnoses this ingress, so nginx.conf
   * must keep the global one as it is. A location may opt out of it for the
   * reason this one does: its URL is a credential. Each that does is held to
   * that in KeysStayOutOfTheLogs.test.js, address by address. At server level
   * an error_log would apply to every URI on the listener.
   */
  assert.ok(
    !/^\s*error_log\s+\/dev\/null/m.test(nginxConf),
    "the global error log must stay a real file",
  );

  const overridesInTemplate = (
    stripComments(template).match(/^\s*error_log\s/gm) || []
  ).length;

  const overridesInLocations = serverBlocks
    .flatMap((serverBlock) => {
      return getLocationBlocks(serverBlock.body);
    })
    .flatMap((location) => {
      return [location, ...location.nested];
    })
    .flatMap((location) => {
      const errorLogs = getDirectives(location.body, "error_log");

      assert.ok(
        errorLogs.length === 0 ||
          errorLogs.join(" ") === "error_log /dev/null crit;",
        `location ${location.spec} overrides the error log with ${errorLogs.join(" ")}`,
      );

      return errorLogs;
    }).length;

  assert.equal(
    overridesInTemplate,
    overridesInLocations,
    "every error_log in the template must sit inside a location",
  );
});

test("the feed regex covers the four calendar feed kinds and the blocklist feeds, and nothing else", () => {
  const pattern = new RegExp(locationRegexSource(CALENDAR_FEED_LOCATION_SPEC));

  const token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCd0";

  for (const uri of [
    `/api/on-call-calendar/user/${token}/shifts.ics`,
    `/api/on-call-calendar/schedule/${token}/schedule.ics`,
    `/api/on-call-calendar/project/${token}/project.ics`,
    // The team's scheduled maintenance calendar carries a token the same way.
    `/api/scheduled-maintenance-calendar/project/${token}/maintenance.ics`,
    // Any path under the four prefixes: a mistyped file name still has the
    // token in it and still must not be logged.
    "/api/on-call-calendar/user/not-a-token/anything",
    "/api/scheduled-maintenance-calendar/project/not-a-token/anything",
    // A blocklist feed (#10345): a firewall that can send no header puts the secret in the path.
    `/api/blocklist-feed/00000000-0000-4000-8000-000000000000/${"a".repeat(64)}/blocklist.txt`,
    `/api/blocklist-feed/00000000-0000-4000-8000-000000000000/${"a".repeat(64)}/blocklist.txt.md5`,
    "/api/blocklist-feed/00000000-0000-4000-8000-000000000000/nftables.nft",
    "/api/blocklist-feed/not-a-feed/anything",
    // On-call page links and custom channel action links carry signed JWTs in their query strings.
    "/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/acknowledge/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/pass-on-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/call/gather-input/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/custom-notification-channel/page/7e98eb9a-c886-445b-bd95-1fd85bbf9125/acknowledge",
    "/api/custom-notification-channel/page/7e98eb9a-c886-445b-bd95-1fd85bbf9125/escalate",
    "/api/custom-notification-channel/page/7e98eb9a-c886-445b-bd95-1fd85bbf9125/resolve",
  ]) {
    assert.ok(pattern.test(uri), `should match ${uri}`);
  }

  for (const uri of [
    // The session-authenticated management routes carry no token and are
    // meant to be logged like any other API call.
    "/api/on-call-calendar/feed/current",
    "/api/on-call-calendar/feed/rotate",
    "/api/on-call-calendar/schedule-feed/00000000-0000-4000-8000-000000000000/current",
    "/api/on-call-calendar/project-feed/current",
    "/api/on-call-calendar/my-shifts?from=2026-01-01",
    // Prefix, not substring.
    "/api/on-call-calendarx/user/abc/shifts.ics",
    "/status-page-api/on-call-calendar/user/abc/shifts.ics",
    "/api/on-call-calendar/users/abc/shifts.ics",
    "/api/on-call-calendar/user",
    "/api/on-call-calendar/",
    // The maintenance calendar's session routes carry no token either.
    "/api/scheduled-maintenance-calendar/project-feed/current",
    "/api/scheduled-maintenance-calendar/project-feed/publish",
    "/api/scheduled-maintenance-calendar/project-feed/rotate",
    "/api/scheduled-maintenance-calendarx/project/abc/maintenance.ics",
    "/status-page-api/scheduled-maintenance-calendar/project/abc/maintenance.ics",
    "/api/scheduled-maintenance-calendar/projects/abc/maintenance.ics",
    "/api/scheduled-maintenance-calendar/",
    // A status page's own calendar is public and carries no token.
    "/maintenance.ics",
    "/status-page/00000000-0000-4000-8000-000000000000/maintenance.ics",
    // The feeds' own records and secrets are session routes, logged like any other API call.
    "/api/security-blocklist-feed/get-list",
    "/api/security-blocklist-feed/00000000-0000-4000-8000-000000000000/rotate-secret",
    "/api/security-blocklist-feed-fetch/get-list",
    "/api/blocklist-feedx/00000000-0000-4000-8000-000000000000/blocklist.txt",
    "/status-page-api/blocklist-feed/00000000-0000-4000-8000-000000000000/blocklist.txt",
    // Ordinary CRUD routes on user-notification-log-timeline and custom-notification-channel stay logged.
    "/api/user-notification-log-timeline/get-list",
    "/api/user-notification-log-timeline/count",
    "/api/user-notification-log-timeline/get-item",
    "/api/user-notification-log-timeline/acknowledge-page",
    "/api/custom-notification-channel/get-list",
    "/api/custom-notification-channel/create",
    "/api/custom-notification-channel/page",
  ]) {
    assert.ok(!pattern.test(uri), `should NOT match ${uri}`);
  }
});

test("nginx location precedence sends feed requests to the calendar block and management requests to /api", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCd0";

  for (const kind of ["user", "schedule", "project"]) {
    assert.equal(
      resolveLocation(locations, `/api/on-call-calendar/${kind}/${token}/x.ics`)
        .spec,
      CALENDAR_FEED_LOCATION_SPEC,
      `a ${kind} feed request must land in the unlogged location, not /api`,
    );
    assert.equal(
      resolveLocation(locations, `/API/on-call-calendar/${kind}/${token}/x.ics`)
        .spec,
      CALENDAR_FEED_LOCATION_SPEC,
      `a mixed-case ${kind} feed request must also land in the unlogged location`,
    );
  }

  assert.equal(
    resolveLocation(
      locations,
      `/api/scheduled-maintenance-calendar/project/${token}/maintenance.ics`,
    ).spec,
    CALENDAR_FEED_LOCATION_SPEC,
    "a maintenance calendar request must land in the unlogged location, not /api",
  );

  assert.equal(
    resolveLocation(locations, "/api/on-call-calendar/feed/current").spec,
    "/api",
    "the management routes must keep landing in /api and being logged",
  );
  assert.equal(
    resolveLocation(
      locations,
      "/api/scheduled-maintenance-calendar/project-feed/current",
    ).spec,
    "/api",
    "the maintenance calendar's management routes must keep landing in /api",
  );
  assert.equal(
    resolveLocation(locations, "/api/on-call-calendar/my-shifts").spec,
    "/api",
  );

  for (const tokenizedPath of [
    "/api/user-notification-log-timeline/acknowledge-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/acknowledge/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/pass-on-page/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/user-notification-log-timeline/call/gather-input/7e98eb9a-c886-445b-bd95-1fd85bbf9125",
    "/api/custom-notification-channel/page/7e98eb9a-c886-445b-bd95-1fd85bbf9125/acknowledge",
  ]) {
    assert.equal(
      resolveLocation(locations, tokenizedPath).spec,
      CALENDAR_FEED_LOCATION_SPEC,
      `${tokenizedPath} must land in the unlogged location, not /api`,
    );
  }

  assert.equal(
    resolveLocation(locations, "/api/user-notification-log-timeline/get-list")
      .spec,
    "/api",
    "ordinary timeline CRUD routes must keep landing in /api and being logged",
  );
  assert.equal(
    resolveLocation(locations, "/api/custom-notification-channel/get-list")
      .spec,
    "/api",
    "ordinary custom channel CRUD routes must keep landing in /api and being logged",
  );
});

test("the calendar feed location proxies exactly like the block it pre-empts", () => {
  /*
   * A regex location wins outright over the prefix locations, so anything the
   * pre-empted block did for the request has to be restated here or it is not
   * done. For the primary ingress that block is /api; for the two status-page
   * servers it is `location /`. The proxy headers are the part that matters
   * for correctness: without X-Forwarded-For the app's rate limiter and IP
   * checks see the gateway's own address for every feed request.
   */
  const REQUIRED_PROXY_HEADERS = [
    "proxy_set_header Host $host;",
    "proxy_set_header X-Real-IP $remote_addr;",
    "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
    "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
  ];

  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);
    const headers = getDirectives(location.body, "proxy_set_header");

    for (const header of REQUIRED_PROXY_HEADERS) {
      assert.ok(
        headers.includes(header),
        `calendar feed location in a server block is missing "${header}"`,
      );
    }

    assert.ok(
      /proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(location.body),
      "the calendar feed location must proxy to the app backend",
    );
    assert.ok(
      /resolver\s+\$\{NGINX_RESOLVER\}/.test(location.body),
      "the calendar feed location must carry the resolver like every other proxying location",
    );
    assert.deepEqual(getDirectives(location.body, "proxy_http_version"), [
      "proxy_http_version 1.1;",
    ]);
  }
});

test("the calendar feed location in the status-page HTTP server keeps the billing redirect", () => {
  /*
   * The first server block's `location /` sends plain-HTTP traffic to https
   * when billing is enabled (the hosted product) and proxies otherwise. The
   * feed location pre-empts it, so a copy without the split would serve a
   * bearer-token feed over plain HTTP on the hosted product.
   */
  const httpStatusPageBlock = serverBlocks.find((block) => {
    return /listen\s+\$\{NGINX_LISTEN_ADDRESS\}7849\s+default_server/.test(
      block.body,
    );
  });

  assert.ok(httpStatusPageBlock, "expected the status-page HTTP server block");

  const rootLocation = getLocationBlocks(httpStatusPageBlock.body).find(
    (location) => {
      return location.spec === "/";
    },
  );
  const feedLocation = findCalendarFeedLocation(httpStatusPageBlock);

  assert.ok(
    /if\s*\(\$billing_enabled\s*=\s*true\)\s*\{\s*return 301 https:\/\/\$host\$request_uri;/.test(
      rootLocation.body,
    ),
    "the premise: location / redirects to https when billing is enabled",
  );
  assert.ok(
    /if\s*\(\$billing_enabled\s*=\s*true\)\s*\{\s*return 301 https:\/\/\$host\$request_uri;/.test(
      feedLocation.body,
    ),
    "the calendar feed location must keep the https redirect of the location it pre-empts",
  );
  assert.ok(
    /if\s*\(\$billing_enabled\s*!=\s*true\)\s*\{\s*proxy_pass \$\{BACKEND_APP_TARGET\};/.test(
      feedLocation.body,
    ),
    "the calendar feed location must still proxy when billing is disabled",
  );
});

test("the calendar feed location does not inherit /api's raised timeouts or body size", () => {
  // A feed is a small GET; a hung render should fail at nginx's 60s default
  // rather than pin a client connection for five minutes. This is also what
  // keeps PROXY_TIMEOUT_LOCATIONS above exact.
  for (const serverBlock of serverBlocks) {
    const location = findCalendarFeedLocation(serverBlock);

    assert.deepEqual(getDirectives(location.body, "proxy_read_timeout"), []);
    assert.deepEqual(getDirectives(location.body, "proxy_send_timeout"), []);
    assert.deepEqual(getDirectives(location.body, "client_max_body_size"), []);
  }
});

test("text/calendar is not added to gzip_types", () => {
  /*
   * Deliberate. A compressed response body is what makes BREACH-style
   * attacks possible when secrets share a response with attacker-influenced
   * content; the feed carries a user's roster, is polled through a
   * bearer-token URL, and is a few kilobytes -- not worth the trade.
   */
  for (const block of serverBlocks) {
    const [gzipTypes] = getDirectives(block.body, "gzip_types");

    assert.ok(gzipTypes);
    assert.ok(
      !gzipTypes.includes("text/calendar"),
      "gzip_types must not include text/calendar",
    );
  }
});

test("the ingest switch defaults to logging ENABLED", () => {
  const mapMatch = template.match(
    /map\s+"\$\{NGINX_INGEST_ACCESS_LOG\}"\s+\$ingest_access_log\s*\{([^}]*)\}/,
  );

  assert.ok(mapMatch, "expected a map driving $ingest_access_log");

  const mapBody = stripComments(mapMatch[1]);

  // "1" is truthy for access_log's if= parameter, so the default logs.
  assert.ok(
    /^\s*default\s+1\s*;/m.test(mapBody),
    "the map default must enable logging",
  );

  // Only explicit off switches disable it. A typo or an empty value must not.
  for (const offValue of ["off", "false", "0", "no"]) {
    assert.ok(
      new RegExp(`^\\s*"${offValue}"\\s+0\\s*;`, "m").test(mapBody),
      `"${offValue}" should map to 0`,
    );
  }

  for (const onValue of ["on", "true", "1", "yes", ""]) {
    assert.ok(
      !new RegExp(`^\\s*"${onValue}"\\s+0\\s*;`, "m").test(mapBody),
      `"${onValue}" must not disable ingest logging`,
    );
  }
});

test("nginx.conf supplies the fallback for an unset NGINX_INGEST_ACCESS_LOG", () => {
  // envsubst leaves ${NGINX_INGEST_ACCESS_LOG} verbatim when the variable is
  // absent from the environment, and nginx then reads it as a variable of that
  // name. Without this declaration the ingress would fail to start with
  // "unknown NGINX_INGEST_ACCESS_LOG variable" on every default install.
  const declaration = nginxConf.match(
    /map\s+\$host\s+\$NGINX_INGEST_ACCESS_LOG\s*\{([^}]*)\}/,
  );

  assert.ok(declaration, "nginx.conf must declare $NGINX_INGEST_ACCESS_LOG");
  assert.ok(
    /default\s+"?on"?\s*;/.test(declaration[1]),
    "the fallback must keep ingest logging on",
  );

  // The declaration has to be in scope before conf.d/default.conf is included.
  assert.ok(
    nginxConf.indexOf("$NGINX_INGEST_ACCESS_LOG") <
      nginxConf.indexOf("include /etc/nginx/conf.d/default.conf;"),
  );

  // And it must live in nginx.conf, which the Dockerfile copies verbatim.
  // Declaring it inside the template would not work: envsubst would rewrite
  // the declaration itself the moment an operator set the variable.
  assert.ok(
    !/map\s+\$host\s+\$NGINX_INGEST_ACCESS_LOG/.test(template),
    "the fallback declaration must not be inside the envsubst-rendered template",
  );
});

// ---------------------------------------------------------------------------
// Immutable caching for content-hashed assets
// ---------------------------------------------------------------------------

function findImmutableLocations(serverBlock) {
  return getLocationBlocks(serverBlock.body).filter((location) => {
    return location.body.includes(IMMUTABLE_CACHE_CONTROL);
  });
}

function findImmutableLocation(serverBlock) {
  return findImmutableLocations(serverBlock).find((location) => {
    return location.spec.includes("/dist/");
  });
}

// Inter, split by script (#12399), and Vazirmatn, its Arabic-script face
// (#12653): named for their content, the same on every host, in one location.
const INTER_SUBSETS_ADDRESS = "/oneuptime-assets/fonts/inter/";
const ARABIC_SCRIPT_FONT_ADDRESS = "/oneuptime-assets/fonts/vazirmatn/";

function isProductFontsLocation(location) {
  return location.spec.startsWith('~ "^/oneuptime-assets/fonts/');
}

test("all three server blocks serve far-future immutable caching for hashed chunks, versioned assets and Inter's subsets", () => {
  const immutableLocations = serverBlocks.flatMap(findImmutableLocations);

  assert.equal(
    immutableLocations.length,
    9,
    "expected hashed-chunk, versioned-asset and Inter immutable locations in all three server blocks",
  );

  for (const serverBlock of serverBlocks) {
    const locations = findImmutableLocations(serverBlock);

    assert.equal(
      locations.length,
      3,
      "each server block must carry immutable locations for hashed chunks, versioned assets and Inter's subsets",
    );
    assert.ok(
      locations.some((location) => {
        return location.spec.includes("/dist/");
      }),
      "missing hashed-chunk immutable location",
    );
    assert.ok(
      locations.some((location) => {
        return location.spec.includes("/assets/");
      }),
      "missing versioned-asset immutable location",
    );
    assert.ok(
      locations.some(isProductFontsLocation),
      "missing Inter's subsets' immutable location",
    );
  }
});

test("the immutable location no longer sends no-store", () => {
  const location = findImmutableLocation(primaryServerBlock);

  assert.ok(!location.body.includes("no-store"), location.body);

  const cacheControlHeaders = getDirectives(location.body, "add_header").filter(
    (directive) => {
      return directive.includes("Cache-Control");
    },
  );

  assert.deepEqual(cacheControlHeaders, [
    `add_header Cache-Control "${IMMUTABLE_CACHE_CONTROL}";`,
  ]);
});

test("any location pinning an immutable Cache-Control hides the upstream one", () => {
  /*
   * This is the invariant that decides whether far-future caching actually
   * happens, and it is not visible in nginx's own add_header list.
   *
   * add_header APPENDS. It cannot replace a header the upstream already sent,
   * and the upstream for these paths was the ExpressStatic handler registered
   * in App/FeatureSet/Frontend/Index.ts with NO maxAge -- so `send` emitted
   * its own "Cache-Control: public, max-age=0". Without proxy_hide_header the
   * client received both headers and honoured the first max-age it saw, which
   * was zero: the immutable header was inert and every page load still
   * re-downloaded the whole bundle. The App sends the immutable header itself
   * since #12392 (FrontendStaticFiles.ts); hiding its own keeps the one a
   * browser gets should it ever send another.
   *
   * Config order between the two directives is irrelevant (they are applied by
   * different modules, not in file order), so only presence is asserted.
   */
  let checked = 0;

  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      const pinsImmutable = getDirectives(location.body, "add_header").some(
        (directive) => {
          return (
            directive.includes("Cache-Control") &&
            directive.includes("immutable")
          );
        },
      );

      if (!pinsImmutable) {
        continue;
      }

      checked++;

      // (and the kept answer's X-Request-Id, for this request's: #12828)
      assert.deepEqual(
        getDirectives(location.body, "proxy_hide_header"),
        ["proxy_hide_header Cache-Control;", "proxy_hide_header X-Request-Id;"],
        `location ${location.spec} adds an immutable Cache-Control on top of the upstream's own instead of replacing it, so browsers keep the upstream max-age=0`,
      );
    }
  }

  assert.equal(
    checked,
    9,
    "expected all nine immutable locations (chunks, versioned assets and Inter's subsets across all three server blocks) to be checked",
  );
});

test("every immutable location keeps its files at the ingress, as long as the App says (#12395)", () => {
  /*
   * Each of these addresses names one file for all time, so the ingress
   * answers every visitor after the first itself - an outage crowd is mostly
   * first visits, which no browser cache helps - and keeps answering while
   * the App restarts. nginx keeps only what the App's own Cache-Control lets
   * anyone keep: no proxy_cache_valid of its own, and the App's headers
   * never ignored, so a missing chunk's no-store 404 is never kept. Keyed by
   * host, as on a custom domain the App picks the frontend by host - but
   * Inter's subsets by address alone: the vendored-asset mount answers every
   * host with the same file, so every host shares one copy (#12399).
   */
  let checked = 0;

  for (const serverBlock of serverBlocks) {
    for (const location of findImmutableLocations(serverBlock)) {
      checked++;

      assert.deepEqual(
        getDirectives(location.body, "proxy_cache"),
        ["proxy_cache static_asset_cache;"],
        location.spec,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_cache_key"),
        [
          isProductFontsLocation(location)
            ? 'proxy_cache_key "$uri";'
            : 'proxy_cache_key "$host$uri";',
        ],
        location.spec,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_cache_lock"),
        ["proxy_cache_lock on;"],
        location.spec,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_cache_use_stale"),
        [
          "proxy_cache_use_stale error timeout http_500 http_502 http_503 http_504;",
        ],
        location.spec,
      );
      assert.ok(
        getDirectives(location.body, "add_header").includes(
          "add_header X-Cache-Status $upstream_cache_status always;",
        ),
        location.spec,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_cache_valid"),
        [],
        location.spec,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_ignore_headers"),
        [],
        location.spec,
      );
    }
  }

  assert.equal(checked, 9);

  // The cache itself, in the http context and kept in every rendering.
  assert.match(
    template,
    /^proxy_cache_path \/var\/cache\/nginx\/static levels=1:2 keys_zone=static_asset_cache:10m max_size=512m inactive=7d use_temp_path=off;$/m,
  );

  const keptOnlyWhenTurnedOn = [
    ...template.matchAll(/^# BEGIN ([a-z-]+)\n[\s\S]*?^# END \1$/gm),
  ].map((block) => {
    return block[0];
  });

  for (const block of keptOnlyWhenTurnedOn) {
    assert.ok(!block.includes("static_asset_cache"), block.slice(0, 80));
  }
});

test("the immutable location reuses pooled upstream connections", () => {
  /*
   * nginx proxies with HTTP/1.0 and "Connection: close" unless told otherwise,
   * which bypasses the upstream{} keepalive pool and costs a fresh TCP
   * connection per bundle chunk -- directly against the point of the block.
   */
  const location = findImmutableLocation(primaryServerBlock);

  assert.deepEqual(getDirectives(location.body, "proxy_http_version"), [
    "proxy_http_version 1.1;",
  ]);

  const connectionHeaders = getDirectives(
    location.body,
    "proxy_set_header",
  ).filter((directive) => {
    return directive.startsWith("proxy_set_header Connection");
  });

  assert.deepEqual(connectionHeaders, ['proxy_set_header Connection "";']);
});

test("every proxying location in the primary ingress asks for HTTP/1.1 upstream", () => {
  const proxyingLocations = getLocationBlocks(primaryServerBlock.body).filter(
    (location) => {
      // grpc_pass locations are a different upstream protocol entirely and
      // carry no proxy_http_version; there is one, /opentelemetry.proto.*.
      return hasDirective(location.body, "proxy_pass");
    },
  );

  assert.ok(
    proxyingLocations.length > 40,
    `only found ${proxyingLocations.length} proxying locations; the parser or the block layout changed`,
  );

  const withoutKeepalive = proxyingLocations
    .filter((location) => {
      return !getDirectives(location.body, "proxy_http_version").includes(
        "proxy_http_version 1.1;",
      );
    })
    .map((location) => {
      return location.spec;
    });

  assert.deepEqual(
    withoutKeepalive,
    PROXY_HTTP_VERSION_EXCEPTIONS,
    "a proxying location without proxy_http_version 1.1 opens a new TCP connection to the app per request",
  );
});

test("every location that asks for HTTP/1.1 upstream also clears Connection: close", () => {
  // proxy_http_version 1.1 on its own is not enough: nginx's built-in default
  // still sends "Connection: close" upstream, which retires the socket after
  // one request. Either spelling neutralises it -- "" outright, or the
  // $connection_upgrade map in nginx.conf, which yields "" for any request
  // that is not a WebSocket handshake.
  const allowedValues = [
    'proxy_set_header Connection "";',
    "proxy_set_header Connection $connection_upgrade;",
  ];

  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      if (!hasDirective(location.body, "proxy_http_version")) {
        continue;
      }

      const connectionHeaders = getDirectives(
        location.body,
        "proxy_set_header",
      ).filter((directive) => {
        return directive.startsWith("proxy_set_header Connection");
      });

      assert.equal(
        connectionHeaders.length,
        1,
        `location ${location.spec} should set Connection exactly once`,
      );
      assert.ok(
        allowedValues.includes(connectionHeaders[0]),
        `location ${location.spec}: ${connectionHeaders[0]}`,
      );
    }
  }

  // $connection_upgrade is what makes the second spelling safe, so pin the map
  // that produces the empty value for non-upgrade requests.
  assert.ok(
    /map\s+\$http_upgrade\s+\$connection_upgrade\s*\{[^}]*''\s+'';/.test(
      nginxConf,
    ),
    "the $connection_upgrade map must still yield an empty Connection for non-WebSocket requests",
  );
});

test("the immutable location still proxies to the app and keeps nosniff", () => {
  const location = findImmutableLocation(primaryServerBlock);

  assert.ok(/proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(location.body));
  assert.ok(
    location.body.includes(
      'add_header X-Content-Type-Options "nosniff" always;',
    ),
  );
});

test("the immutable location repeats every security header of the block it pre-empts", () => {
  /*
   * A regex location wins outright over the /dashboard-style prefix locations,
   * and add_header only inherits DOWN a level -- never sideways from a sibling.
   * So every security header the pre-empted block sets has to be restated in
   * the immutable block or it is simply not sent.
   *
   * This is not a static-asset-only concern. A request for a hashed chunk that
   * does not exist used to fall through ExpressStatic into the SPA catch-all
   * (App/FeatureSet/Frontend/Index.ts), which rendered the authenticated
   * Dashboard document as text/html with a 200, so a crafted
   * /dashboard/dist/a-AAAAAAAA.js reached real HTML through this location.
   * The App answers a missing bundle file 404 now (RouteReservations'
   * getFrontendStaticFileRoutes); whatever answers through this location
   * still carries the same framing protection it would have had.
   *
   * The expected set is derived from the /dashboard block rather than hardcoded,
   * so adding a security header there without adding it here fails loudly.
   */
  const immutableLocation = findImmutableLocation(primaryServerBlock);
  const dashboardLocation = getLocationBlocks(primaryServerBlock.body).find(
    (location) => {
      return location.spec.trim() === "/dashboard";
    },
  );

  assert.ok(
    dashboardLocation,
    "expected a /dashboard prefix location to derive the security-header set from",
  );

  const securityHeaders = getDirectives(
    dashboardLocation.body,
    "add_header",
  ).filter((directive) => {
    return !directive.includes("Cache-Control");
  });

  assert.ok(
    securityHeaders.length >= 3,
    `expected /dashboard to set at least 3 security headers, found ${securityHeaders.length}`,
  );

  for (const header of securityHeaders) {
    assert.ok(
      immutableLocation.body.includes(header),
      `the immutable location pre-empts /dashboard but does not resend "${header}", so a crafted hashed-chunk URL would serve the Dashboard document without it`,
    );
  }
});

test("Inter's subsets: on every host, only a subset's own name, from the App, with the headers of the server it is in (#12399)", () => {
  const subsets = fs.readdirSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "Common",
      "Static",
      "Vendor",
      "fonts",
      "inter",
    ),
  );
  const partial = fs.readFileSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "Common",
      "Views",
      "Partials",
      "InterFontFaces.ejs",
    ),
    "utf8",
  );
  const named = [
    ...partial.matchAll(/url\('(\/oneuptime-assets\/fonts\/inter\/[^']+)'\)/g),
  ].map((match) => {
    return match[1];
  });

  assert.ok(subsets.length > 5, subsets.join(", "));
  assert.ok(named.length > 5, "the faces partial names the subsets");

  for (const serverBlock of serverBlocks) {
    const location = getLocationBlocks(serverBlock.body).find(
      isProductFontsLocation,
    );

    assert.ok(location, "every server block keeps Inter's subsets");

    const pattern = new RegExp(locationRegexSource(location.spec));

    for (const address of [
      ...named,
      ...subsets.map((name) => {
        return `${INTER_SUBSETS_ADDRESS}${name}`;
      }),
    ]) {
      assert.ok(pattern.test(address), `should match ${address}`);
      // Nothing earlier in the server takes it first.
      assert.equal(
        resolveLocation(getLocationBlocks(serverBlock.body), address).spec,
        location.spec,
        address,
      );
    }

    for (const address of [
      // The source, which no page names, and the other fonts.
      "/oneuptime-assets/fonts/InterVariable.woff2",
      "/oneuptime-assets/fonts/VazirmatnArabicVariable.woff2",
      // Names that are not a subset's: no hash, another case, another file.
      "/oneuptime-assets/fonts/inter/inter-latin.woff2",
      "/oneuptime-assets/fonts/inter/inter-latin.EF869DE818.woff2",
      "/oneuptime-assets/fonts/inter/inter-latin.ef869de818.woff2.map",
      "/oneuptime-assets/fonts/inter/",
      "/oneuptime-assets/fonts/inter/nested/inter-latin.ef869de818.woff2",
      // Not at the root.
      "/status-page/oneuptime-assets/fonts/inter/inter-latin.ef869de818.woff2",
    ]) {
      assert.ok(!pattern.test(address), `should NOT match ${address}`);
    }

    // The App serves them, as it serves the rest of /oneuptime-assets.
    assert.deepEqual(getDirectives(location.body, "proxy_pass"), [
      "proxy_pass ${BACKEND_APP_TARGET};",
    ]);

    // The headers every immutable location of its server adds.
    const securityHeaders = (candidate) => {
      return getDirectives(candidate.body, "add_header").filter((directive) => {
        return /X-(Content-Type-Options|Frame-Options|XSS-Protection)/.test(
          directive,
        );
      });
    };

    for (const other of findImmutableLocations(serverBlock)) {
      assert.deepEqual(
        securityHeaders(location),
        securityHeaders(other),
        other.spec,
      );
    }
  }

  // On the plain-HTTP status-page server, the same redirect to https as its other files.
  const [plainHttp] = serverBlocks;
  const plainHttpLocation = getLocationBlocks(plainHttp.body).find(
    isProductFontsLocation,
  );

  assert.ok(
    plainHttpLocation.body.includes(
      "if ($billing_enabled = true) {\n            return 301 https://$host$request_uri;",
    ),
  );
});

test("Vazirmatn: on every host, only its own content-named file, from the App, in the location that keeps Inter's (#12653)", () => {
  const files = fs.readdirSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "Common",
      "Static",
      "Vendor",
      "fonts",
      "vazirmatn",
    ),
  );
  const partial = fs.readFileSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "Common",
      "Views",
      "Partials",
      "ArabicScriptFontFace.ejs",
    ),
    "utf8",
  );
  const named = [
    ...partial.matchAll(
      /url\('(\/oneuptime-assets\/fonts\/vazirmatn\/[^']+)'\)/g,
    ),
  ].map((match) => {
    return match[1];
  });

  assert.equal(files.length, 1, files.join(", "));
  assert.equal(named.length, 2, "the partial names the file, twice");

  for (const serverBlock of serverBlocks) {
    const location = getLocationBlocks(serverBlock.body).find(
      isProductFontsLocation,
    );

    assert.ok(location, "every server block keeps the product's fonts");

    const pattern = new RegExp(locationRegexSource(location.spec));

    for (const address of [
      ...named,
      `${ARABIC_SCRIPT_FONT_ADDRESS}${files[0]}`,
    ]) {
      assert.ok(pattern.test(address), `should match ${address}`);
      // Nothing earlier in the server takes it first.
      assert.equal(
        resolveLocation(getLocationBlocks(serverBlock.body), address).spec,
        location.spec,
        address,
      );
    }

    for (const address of [
      // Its address before it was named for its content, and the frontends'.
      "/oneuptime-assets/fonts/VazirmatnArabicVariable.woff2",
      "/status-page/assets/fonts/VazirmatnArabicVariable.woff2",
      // Names that are not its own: no hash, another case, another script.
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.woff2",
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.84A382E46C.woff2",
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-latin.84a382e46c.woff2",
      "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.84a382e46c.woff2.map",
      // Each font in the other's folder.
      "/oneuptime-assets/fonts/inter/vazirmatn-arabic.84a382e46c.woff2",
      "/oneuptime-assets/fonts/vazirmatn/inter-latin.ef869de818.woff2",
      "/oneuptime-assets/fonts/vazirmatn/",
      // Not at the root.
      "/status-page/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.84a382e46c.woff2",
    ]) {
      assert.ok(!pattern.test(address), `should NOT match ${address}`);
    }
  }
});

test("the immutable regex matches content-hashed chunks only", () => {
  const location = findImmutableLocation(primaryServerBlock);

  assert.ok(
    location.spec.startsWith("~ "),
    `expected a case-sensitive regex location, got: ${location.spec}`,
  );

  const pattern = new RegExp(locationRegexSource(location.spec));

  const shouldMatch = [
    "/dashboard/dist/chunk-VBWK6RSS.js",
    "/admin/dist/chunk-A2B3C4D5.js",
    "/accounts/dist/chunk-ZZZZ2345.css",
    "/status-page/dist/chunk-QWERTY23.js",
    "/public-dashboard/dist/chunk-ABCDEFGH.js",
    "/dashboard/dist/nested/chunk-ABCDEFGH.js",
    // A production build's entry, named for its content (#12411).
    "/dashboard/dist/Index-VBWK6RSS.js",
    "/accounts/dist/Index-ABCDEFGH.js",
    "/status-page/dist/Index-A2B3C4D5.js",
  ];

  for (const uri of shouldMatch) {
    assert.ok(pattern.test(uri), `should match ${uri}`);
  }

  const shouldNotMatch = [
    // A development build's esbuild ENTRY file is not content-hashed. A
    // year-long cache entry here would pin a client to one build forever.
    "/dashboard/dist/Index.js",
    "/accounts/dist/Index.js",
    // HTML entrypoints must keep revalidating.
    "/dashboard",
    "/dashboard/",
    "/dashboard/index.html",
    "/dashboard/dist/index.html",
    "/status-page/index.html",
    // Not under /dist/.
    "/dashboard/assets/js/tailwind-3.4.5.js",
    "/dashboard/assets/fonts/VazirmatnArabicVariable.woff2",
    // Lowercase is not esbuild's hash alphabet, so a hand-written name with a
    // dash in it cannot be mistaken for a content hash.
    "/dashboard/dist/mermaid-wrapper.js",
    // Unknown app prefixes are not covered.
    "/docs/dist/chunk-ABCDEFGH.js",
    // Query strings are not part of the location match, but a hash-looking
    // path segment that is not a bundle must still miss.
    "/dashboard/dist/chunk-ABCDEFGH.json",
  ];

  for (const uri of shouldNotMatch) {
    assert.ok(!pattern.test(uri), `should NOT match ${uri}`);
  }
});

test("any location regex containing braces is quoted", () => {
  // nginx's config tokeniser ends a word at an unquoted "{". A regex with a
  // repetition quantifier -- {8,} in the immutable asset location -- therefore
  // has to be written in double quotes, or nginx reads that brace as the start
  // of the location block and refuses to start. This is invisible until the
  // container boots, so it is worth pinning down here.
  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      if (!location.spec.startsWith("~")) {
        continue;
      }

      const expression = location.spec.replace(/^~\*?/, "").trim();

      if (!/[{}]/.test(expression)) {
        continue;
      }

      assert.ok(
        /^".*"$/.test(expression),
        `location regex uses braces but is not quoted: ${location.spec}`,
      );
    }
  }
});

test("HTML entrypoints revalidate on every load from their prefix locations", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const appPath of ["/dashboard", "/admin", "/accounts"]) {
    const location = locations.find((candidate) => {
      return candidate.spec === appPath;
    });

    assert.ok(location, `missing location ${appPath}`);
    assert.deepEqual(
      getDirectives(location.body, "add_header").filter((header) => {
        return header.startsWith("add_header Cache-Control ");
      }),
      ["add_header Cache-Control $spa_cache_control always;"],
      `${appPath} must keep no-store on its pages ($spa_cache_control) so authenticated documents are not cached`,
    );
    // The App's own Cache-Control - env.js's private no-store - still reaches the browser.
    assert.ok(
      !getDirectives(location.body, "proxy_hide_header").includes(
        "proxy_hide_header Cache-Control;",
      ),
      `${appPath} must not hide the App's Cache-Control`,
    );
  }

  for (const appPath of ["/status-page", "/public-dashboard"]) {
    const location = locations.find((candidate) => {
      return candidate.spec === appPath;
    });

    assert.ok(location, `missing location ${appPath}`);
    assert.ok(
      location.body.includes(
        'add_header Cache-Control "no-cache, must-revalidate" always;',
      ),
      `${appPath} must revalidate with ETag/304 without blocking conditional requests via no-store`,
    );
  }
});

/*
 * $spa_cache_control: what /accounts, /dashboard and /admin add to the App's
 * Cache-Control (#12400). It is no-store on every page, on env.js and on
 * every error, as before. It adds nothing to a file the App says anyone may
 * keep and ask for again: a development build's Index.js, build.json, the
 * reading-direction script, the icons and images. Those used to get no-store
 * beside the App's own header, and were downloaded whole on every load.
 * Read from the template, and run as nginx runs a map: the first regex that
 * matches, in the order written, else the default. FrontendFilesRevalidate
 * .test.js runs it in a real nginx.
 */
const SPA_CACHE_CONTROL_MAP_PATTERN =
  /^map\s+"([^"]*)"\s+\$spa_cache_control\s*\{([^}]*)\}/m;

const SPA_NO_STORE = "no-cache, no-store, must-revalidate";

function spaCacheControlMap() {
  const match = SPA_CACHE_CONTROL_MAP_PATTERN.exec(stripComments(template));

  assert.ok(match, "expected a map driving $spa_cache_control");

  const unquote = (word) => {
    return word.startsWith('"') ? word.slice(1, -1) : word;
  };

  const entries = match[2]
    .split(";")
    .map((entry) => {
      return entry.trim();
    })
    .filter((entry) => {
      return entry.length > 0;
    })
    .map((entry) => {
      const parsed = /^("[^"]*"|\S+)\s+("[^"]*"|\S+)$/.exec(entry);

      assert.ok(parsed, `could not read the map entry ${entry}`);

      return { key: unquote(parsed[1]), value: unquote(parsed[2]) };
    });

  return { source: match[1], entries };
}

// What nginx adds to an answer the App sent with these two headers.
function spaCacheControlFor(cacheControl, contentType) {
  const { entries } = spaCacheControlMap();
  const subject = `${cacheControl}|${contentType}`;

  for (const entry of entries) {
    if (!entry.key.startsWith("~")) {
      continue;
    }

    const caseless = entry.key.startsWith("~*");
    const pattern = new RegExp(
      entry.key.slice(caseless ? 2 : 1),
      caseless ? "i" : "",
    );

    if (pattern.test(subject)) {
      return entry.value;
    }
  }

  return entries.find((entry) => {
    return entry.key === "default";
  }).value;
}

// A string constant of the Rust server source, as it is written there.
function sourceConstant(relativePath, name) {
  const source = fs.readFileSync(
    path.join(NGINX_DIRECTORY, "..", "..", relativePath),
    "utf8",
  );
  const match = new RegExp(`pub const ${name}:\\s*&str\\s*=\\s*"([^"]*)"`).exec(
    source,
  );

  assert.ok(match, `expected ${name} in ${relativePath}`);

  return match[1];
}

test("$spa_cache_control reads the App's Cache-Control and Content-Type, and is no-store unless one of its regexes says otherwise", () => {
  const { source, entries } = spaCacheControlMap();

  assert.equal(
    source,
    "$upstream_http_cache_control|$upstream_http_content_type",
  );
  assert.deepEqual(
    entries.filter((entry) => {
      return entry.key === "default";
    }),
    [{ key: "default", value: SPA_NO_STORE }],
  );
  // Every other key a regex, which nginx tries in the order written.
  assert.ok(
    entries.every((entry) => {
      return entry.key === "default" || entry.key.startsWith("~");
    }),
    JSON.stringify(entries),
  );
  // It yields only no-store, or nothing at all.
  assert.deepEqual(
    [
      ...new Set(
        entries.map((entry) => {
          return entry.value;
        }),
      ),
    ].sort(),
    ["", SPA_NO_STORE],
  );
});

test("$spa_cache_control adds nothing to a file the App says anyone may keep and ask for again, nor to the 304 it answers it with", () => {
  const revalidated = sourceConstant(
    "rust/crates/ou-app/src/frontend/files.rs",
    "REVALIDATED_CACHE_CONTROL",
  );
  const immutable = sourceConstant(
    "rust/crates/ou-app/src/frontend/files.rs",
    "IMMUTABLE_CACHE_CONTROL",
  );

  for (const [cacheControl, contentType] of [
    // A development build's Index.js, the reading-direction script.
    [revalidated, "application/javascript; charset=UTF-8"],
    // build.json.
    [revalidated, "application/json; charset=UTF-8"],
    // The icons and images.
    [revalidated, "image/svg+xml"],
    [revalidated, "image/vnd.microsoft.icon"],
    [revalidated, "image/png"],
    // The 304 for any of them: the App's Cache-Control, no Content-Type.
    [revalidated, ""],
    // A hashed file, which the regex locations take first, as the App says too.
    [immutable, "application/javascript; charset=UTF-8"],
    ["PUBLIC, MAX-AGE=0", "text/css"],
  ]) {
    assert.equal(
      spaCacheControlFor(cacheControl, contentType),
      "",
      `${cacheControl} | ${contentType}`,
    );
  }
});

test("$spa_cache_control is no-store on every page, env.js, an error, and anything the App does not call public", () => {
  const environment = sourceConstant(
    "rust/crates/ou-frontend-host/src/spa/env_and_assets.rs",
    "FRONTEND_ENVIRONMENT_CACHE_CONTROL",
  );
  const revalidated = sourceConstant(
    "rust/crates/ou-app/src/frontend/files.rs",
    "REVALIDATED_CACHE_CONTROL",
  );

  for (const [cacheControl, contentType] of [
    // A page, which carries its settings (#12396, #12423), and env.js.
    [environment, "text/html; charset=utf-8"],
    [environment, "application/javascript; charset=utf-8"],
    // A page whose settings could not be built: no Cache-Control at all.
    ["", "text/html; charset=utf-8"],
    // A page, even one the App would call public.
    [revalidated, "text/html; charset=UTF-8"],
    ["public, max-age=600", "TEXT/HTML"],
    // A file the App does not have: 404, no-store.
    ["no-store", "text/plain; charset=utf-8"],
    // nginx's own 502, a redirect: nothing from the App.
    ["", ""],
    ["", "application/json; charset=utf-8"],
    // What the App does not call public, or says no one may keep or share.
    ["no-cache", "application/manifest+json; charset=utf-8"],
    ["max-age=600", "application/javascript"],
    ["public, no-store", "application/javascript"],
    ["public, max-age=600, private", "application/json"],
    ["Private, Public", "image/png"],
    ["publicity=1", "image/png"],
  ]) {
    assert.equal(
      spaCacheControlFor(cacheControl, contentType),
      SPA_NO_STORE,
      `${cacheControl} | ${contentType}`,
    );
  }
});

test("every env.js proxy preserves the application's private no-store response", () => {
  for (const serverBlock of serverBlocks) {
    const isPrimary = serverBlock === primaryServerBlock;
    const envPaths = isPrimary
      ? [
          "/accounts/env.js",
          "/dashboard/env.js",
          "/admin/env.js",
          "/status-page/env.js",
          "/public-dashboard/env.js",
        ]
      : ["/status-page/env.js", "/public-dashboard/env.js"];
    const locations = getLocationBlocks(serverBlock.body);

    for (const envPath of envPaths) {
      const location = resolveLocation(locations, envPath);

      assert.ok(location, `missing nginx route for ${envPath}`);
      assert.ok(
        !getDirectives(location.body, "proxy_hide_header").includes(
          "proxy_hide_header Cache-Control;",
        ),
        `${envPath} must preserve the upstream private no-store Cache-Control`,
      );
      assert.ok(
        !location.body.includes("immutable"),
        `${envPath} must never resolve to an immutable-cache location`,
      );
    }
  }
});

test("nginx location precedence sends chunks to the immutable block and pages to the app block", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const immutableLocation = findImmutableLocation(primaryServerBlock);

  assert.equal(
    resolveLocation(locations, "/dashboard/dist/chunk-VBWK6RSS.js").spec,
    immutableLocation.spec,
    "a regex location must win over the /dashboard prefix",
  );

  assert.equal(
    resolveLocation(locations, "/dashboard/dist/Index.js").spec,
    "/dashboard",
    "the unhashed entry file must fall through to the revalidating prefix location",
  );

  assert.equal(
    resolveLocation(locations, "/dashboard/dist/Index-VBWK6RSS.js").spec,
    immutableLocation.spec,
    "a production build's entry, named for its content, is cached like a chunk",
  );

  assert.equal(resolveLocation(locations, "/dashboard").spec, "/dashboard");
  assert.equal(resolveLocation(locations, "/admin").spec, "/admin");
});

test("the custom-domain server blocks also carry immutable caching for chunks and versioned assets", () => {
  const otherBlocks = serverBlocks.filter((block) => {
    return block !== primaryServerBlock;
  });

  assert.equal(otherBlocks.length, 2);

  for (const block of otherBlocks) {
    const immutableLocations = findImmutableLocations(block);
    assert.equal(immutableLocations.length, 3);

    for (const location of immutableLocations) {
      assert.ok(location.body.includes(IMMUTABLE_CACHE_CONTROL));
      assert.deepEqual(getDirectives(location.body, "proxy_hide_header"), [
        "proxy_hide_header Cache-Control;",
        "proxy_hide_header X-Request-Id;",
      ]);
      assert.deepEqual(getDirectives(location.body, "proxy_http_version"), [
        "proxy_http_version 1.1;",
      ]);
    }
  }
});

// ---------------------------------------------------------------------------
// proxy read/send timeouts (GH#3434)
// ---------------------------------------------------------------------------

const AI_GENERATION_LOCATION_SPEC =
  '~ "^/api/(ai-chat/|ai-insight/|external-mcp-server/test$|llm-provider/test$|data-observability/checks/suggest$|[^/]+/(generate-(postmortem|note)-from-ai|draft-with-ai|ai-explanation|similar-ai-check|ai-digest)(/|$)|(dashboard|monitor)/import/convert-query-with-ai$)"';

const CUSTOM_DOMAIN_VERIFICATION_LOCATION_SPEC =
  '~ "^/api/(status-page-domain|dashboard-domain|form-domain)/(verify-cname|check-dns|order-ssl|reissue-ssl)(/|$)"';

/*
 * Every location in the primary ingress that overrides nginx's 60s default
 * proxy_read_timeout/proxy_send_timeout, and why it needs to. Pinned exactly,
 * in both directions.
 *
 * Synchronous AI endpoints and custom-domain verification/SSL endpoints get
 * 300s via their dedicated regex locations, while regular /api requests fail
 * fast at nginx's 60s default. /mcp is bounded at 120s instead of 86400s so
 * stale SSE connections do not pin workers for 24h.
 */
const PROXY_TIMEOUT_LOCATIONS = {
  [AI_GENERATION_LOCATION_SPEC]: "300s", // synchronous LLM generation/chat endpoints — GH#3434
  [CUSTOM_DOMAIN_VERIFICATION_LOCATION_SPEC]: "300s", // custom-domain DNS verification and ACME SSL orders — GH#1692
  "/realtime": "300s", // idle Socket.IO WebSockets between heartbeats — issue #12032
  "/mqtt": "300s", // device-controlled keepalive intervals
  "/mcp": "120s", // bounded MCP SSE connections
};

/*
 * Mirrors INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS in
 * Common/Server/Services/AIService.ts, which is the source of truth. These
 * tests are node:test JavaScript and cannot import a TypeScript constant, so
 * the value is restated here and the matching assertion — that the app's
 * ceiling stays inside this proxy budget — is duplicated in
 * Common/Tests/Server/API/AIGenerationRequestBudget.test.ts.
 */
const INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS = 4 * 60 * 1000;

function getProxyTimeoutMap(directiveName) {
  const map = {};

  for (const location of getLocationBlocks(primaryServerBlock.body)) {
    const [directive] = getDirectives(location.body, directiveName);

    if (directive) {
      map[location.spec] = directive
        .replace(new RegExp(`^\\s*${directiveName}\\s+`), "")
        .replace(/;$/, "");
    }
  }

  return map;
}

test("the AI /api ingress waits out a synchronous AI generation while regular /api stays at 60s", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const aiPath of [
    "/api/incident/generate-postmortem-from-ai/00000000-0000-4000-8000-000000000000",
    "/api/incident/generate-note-from-ai/00000000-0000-4000-8000-000000000000",
    "/api/incident-episode/generate-postmortem-from-ai/00000000-0000-4000-8000-000000000000",
    "/api/alert/generate-note-from-ai/00000000-0000-4000-8000-000000000000",
    "/api/scheduled-maintenance/generate-note-from-ai/00000000-0000-4000-8000-000000000000",
    "/api/ai-chat/send-message",
    "/api/ai-insight/triage-run",
    "/api/external-mcp-server/test",
    "/api/llm-provider/test",
    "/api/data-observability/checks/suggest",
    "/api/detection-rule/draft-with-ai",
    "/api/telemetry-exception/ai-explanation/00000000-0000-4000-8000-000000000000",
    "/api/dashboard/import/convert-query-with-ai",
  ]) {
    assert.equal(
      resolveLocation(locations, aiPath).spec,
      AI_GENERATION_LOCATION_SPEC,
      `${aiPath} must land in the 300s AI generation location`,
    );
  }

  for (const regularApiPath of [
    "/api/incident/get-list",
    "/api/external-mcp-server/get-list",
    "/api/llm-provider/get-list",
  ]) {
    assert.equal(
      resolveLocation(locations, regularApiPath).spec,
      "/api",
      `${regularApiPath} must stay on location /api (60s default timeout)`,
    );
  }

  for (const domainResource of [
    "status-page-domain",
    "dashboard-domain",
    "form-domain",
  ]) {
    for (const action of [
      "verify-cname",
      "check-dns",
      "order-ssl",
      "reissue-ssl",
    ]) {
      const domainPath = `/api/${domainResource}/${action}/00000000-0000-4000-8000-000000000000`;
      assert.equal(
        resolveLocation(locations, domainPath).spec,
        CUSTOM_DOMAIN_VERIFICATION_LOCATION_SPEC,
        `${domainPath} must land in the 300s custom-domain verification location`,
      );
    }

    assert.equal(
      resolveLocation(locations, `/api/${domainResource}/get-list`).spec,
      "/api",
      `/api/${domainResource}/get-list must stay on location /api (60s default timeout)`,
    );
  }

  const aiLocation = locations.find((location) => {
    return location.spec === AI_GENERATION_LOCATION_SPEC;
  });

  assert.ok(aiLocation, "missing AI generation location");

  assert.deepEqual(getDirectives(aiLocation.body, "proxy_read_timeout"), [
    "proxy_read_timeout 300s;",
  ]);
  assert.deepEqual(getDirectives(aiLocation.body, "proxy_send_timeout"), [
    "proxy_send_timeout 300s;",
  ]);

  const apiLocation = locations.find((location) => {
    return location.spec === "/api";
  });

  assert.ok(apiLocation, "missing location /api");
  assert.deepEqual(getDirectives(apiLocation.body, "proxy_read_timeout"), []);
  assert.deepEqual(getDirectives(apiLocation.body, "proxy_send_timeout"), []);
});

test("only the locations that need minutes override the 60s proxy default", () => {
  assert.deepEqual(
    getProxyTimeoutMap("proxy_read_timeout"),
    PROXY_TIMEOUT_LOCATIONS,
  );

  // Each of the three raises both halves — a read budget without a matching
  // send budget still strands a large request body at 60s.
  assert.deepEqual(
    getProxyTimeoutMap("proxy_send_timeout"),
    PROXY_TIMEOUT_LOCATIONS,
  );
});

test("nothing above the location blocks overrides the proxy timeouts", () => {
  /*
   * A proxy_read_timeout at http or server level would be inherited by every
   * location, making the per-location assertions above vacuous — and would
   * hand a five-minute budget to ingest endpoints that should fail fast.
   */
  assert.deepEqual(getDirectives(nginxConf, "proxy_read_timeout"), []);
  assert.deepEqual(getDirectives(nginxConf, "proxy_send_timeout"), []);

  for (const block of serverBlocks) {
    let outsideLocations = stripComments(block.body);

    for (const location of getLocationBlocks(block.body)) {
      outsideLocations = outsideLocations.replace(location.body, "");
    }

    assert.deepEqual(getDirectives(outsideLocations, "proxy_read_timeout"), []);
    assert.deepEqual(getDirectives(outsideLocations, "proxy_send_timeout"), []);
  }
});

test("the AI /api proxy budget stays above the app's own AI generation ceiling", () => {
  /*
   * The two bounds are a pair: the app must give up first so the browser gets
   * the provider's real error, and the proxy must not give up first because
   * all it can produce is a 504 the UI renders as a generic connection error.
   * Whichever of these two numbers moves, it has to stay on its own side.
   */
  const [directive] = getDirectives(
    getLocationBlocks(primaryServerBlock.body).find((location) => {
      return location.spec === AI_GENERATION_LOCATION_SPEC;
    }).body,
    "proxy_read_timeout",
  );

  const proxyBudgetInMs = parseInt(directive.match(/(\d+)s;/)[1], 10) * 1000;

  assert.ok(
    proxyBudgetInMs > INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS,
    `AI location gives a request ${proxyBudgetInMs}ms but the app allows an LLM call ${INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS}ms — the proxy would time out first and the user would see a 504 instead of the provider's error`,
  );
});

/*
 * Framing protection on the browser-facing SPA locations.
 *
 * Three of the SPAs the ingress serves take credentials or act on an
 * authenticated session with a click: /accounts is the sign-in and password
 * flow, /admin is the instance-wide admin console, /dashboard is the product
 * itself. Framing any of them is the classic clickjacking setup -- an attacker
 * page overlays an invisible iframe and the victim's click lands on "delete
 * project" or on a login form they think belongs to the attacker's site.
 *
 * Two of the SPAs are the opposite case by design: /status-page and
 * /public-dashboard exist to be embedded in customers' own pages, and DENY
 * there would break that. So this is not "every location gets the header" --
 * it is a deliberate split, and the split is what these tests pin. Both halves
 * are asserted, because a well-meaning "harden everything" change is exactly
 * how the embeddable half would break.
 *
 * add_header never inherits sideways between sibling locations, so each block
 * must carry its own copy; there is no server-level default to fall back on.
 */
const FRAME_PROTECTION_HEADERS = [
  'add_header X-Frame-Options "DENY" always;',
  'add_header X-XSS-Protection "1; mode=block" always;',
];

const CREDENTIAL_TAKING_SPA_LOCATIONS = ["/accounts", "/admin", "/dashboard"];

// Meant to be iframed by customers; DENY here would be a regression.
const EMBEDDABLE_SPA_LOCATIONS = ["/status-page", "/public-dashboard"];

const findPrefixLocation = (spec) => {
  return getLocationBlocks(primaryServerBlock.body).find((location) => {
    return location.spec.trim() === spec;
  });
};

for (const spec of CREDENTIAL_TAKING_SPA_LOCATIONS) {
  test(`${spec} refuses to be framed`, () => {
    const location = findPrefixLocation(spec);

    assert.ok(location, `expected a ${spec} prefix location in the ingress`);

    for (const header of FRAME_PROTECTION_HEADERS) {
      assert.ok(
        location.body.includes(header),
        `${spec} serves an authenticated document but does not send "${header}", so an attacker page can frame it and steal clicks`,
      );
    }
  });

  test(`${spec} still sends nosniff and a no-store Cache-Control`, () => {
    const location = findPrefixLocation(spec);

    assert.ok(
      location.body.includes(
        'add_header X-Content-Type-Options "nosniff" always;',
      ),
      `${spec} must keep nosniff`,
    );
    assert.ok(
      location.body.includes(
        "add_header Cache-Control $spa_cache_control always;",
      ),
      `${spec} serves an authenticated document and must not be cached`,
    );
    assert.equal(
      spaCacheControlFor("", "text/html; charset=utf-8"),
      SPA_NO_STORE,
      `${spec} serves an authenticated document and must not be cached`,
    );
  });
}

for (const spec of EMBEDDABLE_SPA_LOCATIONS) {
  test(`${spec} stays embeddable`, () => {
    const location = findPrefixLocation(spec);

    assert.ok(location, `expected a ${spec} prefix location in the ingress`);

    assert.ok(
      !location.body.includes("X-Frame-Options"),
      `${spec} is meant to be embedded in a customer's own page; X-Frame-Options here breaks that`,
    );
  });
}

test("every add_header on a browser-facing SPA location uses the always flag", () => {
  /*
   * Without `always`, nginx attaches the header only on 2xx/3xx (and a short
   * list of redirects). The responses that matter most for framing are the
   * ones that are NOT 2xx -- an error page rendered inside an iframe is still
   * a page an attacker can overlay -- so a dropped `always` silently narrows
   * the protection to the happy path.
   */
  for (const spec of [
    ...CREDENTIAL_TAKING_SPA_LOCATIONS,
    ...EMBEDDABLE_SPA_LOCATIONS,
  ]) {
    const location = findPrefixLocation(spec);

    for (const directive of getDirectives(location.body, "add_header")) {
      assert.ok(
        /\balways\s*;$/.test(directive.trim()),
        `${spec} has an add_header without the always flag, so it is dropped on error responses: ${directive}`,
      );
    }
  }
});

// ---------------------------------------------------------------------------
// The docs' and the API reference's sitemaps
// ---------------------------------------------------------------------------

/*
 * The sitemap index (/sitemap.xml, served by Home) lists the docs' and the
 * API reference's sitemaps at the site's root, beside Home's own. The app
 * builds them, at /docs/sitemap.xml and /reference/sitemap.xml. Without this
 * location the two root addresses fall to "location /", which with
 * BILLING_ENABLED=true is Home - a 404 page - and the index would list two
 * sitemaps that do not exist.
 */
const SITEMAP_LOCATION_SPEC = "~ ^/sitemap-(docs|reference)\\.xml$";

const APP_SITEMAPS = {
  "/sitemap-docs.xml": "/docs/sitemap.xml",
  "/sitemap-reference.xml": "/reference/sitemap.xml",
};

// What the location's rewrites make of a request path, as nginx applies them.
function rewrittenBySitemapLocation(location, uri) {
  for (const directive of getDirectives(location.body, "rewrite")) {
    const parts = directive.replace(/;$/, "").split(" ");
    const pattern = new RegExp(parts[1]);

    if (pattern.test(uri)) {
      return uri.replace(pattern, parts[2]);
    }
  }

  return uri;
}

test("the docs and reference sitemaps are routed exactly once, in the primary ingress", () => {
  const routed = serverBlocks.map((block) => {
    return getLocationBlocks(block.body).filter((location) => {
      return location.spec === SITEMAP_LOCATION_SPEC;
    }).length;
  });

  assert.equal(
    routed.reduce((sum, count) => {
      return sum + count;
    }, 0),
    1,
    "exactly one location may route the docs' and the reference's sitemaps",
  );
  assert.ok(
    findLocation(primaryServerBlock, SITEMAP_LOCATION_SPEC),
    "the primary ingress must route the docs' and the reference's sitemaps",
  );
});

test("nginx location precedence sends the two sitemaps to their block, and every other sitemap to Home", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const uri of Object.keys(APP_SITEMAPS)) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      SITEMAP_LOCATION_SPEC,
      `${uri} must land in the sitemap location, not in "location /" (Home when billing is on)`,
    );
  }

  // Home's own sitemaps, the retired tag sitemaps, and near misses stay Home's.
  for (const uri of [
    "/sitemap.xml",
    "/sitemap-pages.xml",
    "/sitemap-compare.xml",
    "/sitemap-blog-1.xml",
    "/sitemap-tags-1.xml",
    "/sitemap-docs.xml.gz",
    "/sitemap-docsxml",
    "/sitemap-documentation.xml",
    "/blog/sitemap-docs.xml",
  ]) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      "/",
      `${uri} must stay with "location /"`,
    );
  }

  // The app's own addresses are the docs' and the reference's locations.
  assert.equal(resolveLocation(locations, "/docs/sitemap.xml").spec, "/docs");
  assert.equal(
    resolveLocation(locations, "/reference/sitemap.xml").spec,
    "/reference",
  );
});

test("the sitemap location hands the app each sitemap at the app's own address", () => {
  const location = findLocation(primaryServerBlock, SITEMAP_LOCATION_SPEC);

  assert.deepEqual(getDirectives(location.body, "rewrite"), [
    "rewrite ^/sitemap-docs\\.xml$ /docs/sitemap.xml break;",
    "rewrite ^/sitemap-reference\\.xml$ /reference/sitemap.xml break;",
  ]);

  for (const [uri, appPath] of Object.entries(APP_SITEMAPS)) {
    assert.equal(rewrittenBySitemapLocation(location, uri), appPath);
  }

  assert.deepEqual(getDirectives(location.body, "return"), []);
});

test("the sitemap location proxies to the app whatever billing says", () => {
  const location = findLocation(primaryServerBlock, SITEMAP_LOCATION_SPEC);

  assert.deepEqual(
    getDirectives(location.body, "proxy_pass"),
    ["proxy_pass ${BACKEND_APP_TARGET};"],
    "exactly one proxy_pass: the app",
  );
  assert.ok(
    !location.body.includes("$billing_enabled"),
    "the sitemap location must not branch on billing: Home has no such sitemaps",
  );
  assert.ok(
    !location.body.includes("$backend_home"),
    "the sitemap location must never proxy to Home",
  );
  assert.ok(
    !/\bif\s*\(/.test(location.body),
    "the sitemap location must proxy unconditionally",
  );
});

test("the sitemap location proxies like the /docs location it hands requests to", () => {
  const sitemaps = findLocation(primaryServerBlock, SITEMAP_LOCATION_SPEC);
  const docs = findLocation(primaryServerBlock, "/docs");

  for (const directive of ["proxy_set_header", "proxy_http_version"]) {
    assert.deepEqual(
      getDirectives(sitemaps.body, directive),
      getDirectives(docs.body, directive),
      `the sitemap location must ${directive} exactly as /docs does`,
    );
  }

  assert.deepEqual(getDirectives(sitemaps.body, "access_log"), []);
  assert.deepEqual(getDirectives(sitemaps.body, "add_header"), []);
});

// ---------------------------------------------------------------------------
// OAuth discovery documents for the MCP server
// ---------------------------------------------------------------------------

/*
 * An MCP client is told one thing - https://<host>/mcp - and has to find out
 * for itself where to sign its user in. It does that by fetching two JSON
 * documents from the ORIGIN's well-known paths, with the resource path as a
 * suffix (RFC 9728 section 3.1, RFC 8414 section 3.1):
 *
 *   /.well-known/oauth-protected-resource[/mcp]
 *   /.well-known/oauth-authorization-server[/mcp]
 *
 * The app serves them (it also serves /mcp), but nothing under /.well-known
 * was routed to the app on the primary ingress: those paths fell to
 * `location /`, which with BILLING_ENABLED=true is the marketing Home
 * service. A client would get Home's 404 page, conclude the server has no
 * authorization server, and never show a sign-in. The failure is silent on
 * both ends, so the routing is pinned here.
 */
const OAUTH_DISCOVERY_LOCATION_SPEC =
  "~ ^/\\.well-known/oauth-(authorization-server|protected-resource)(/|$)";

const OAUTH_DISCOVERY_PATHS = [
  "/.well-known/oauth-protected-resource",
  "/.well-known/oauth-protected-resource/mcp",
  "/.well-known/oauth-authorization-server",
  "/.well-known/oauth-authorization-server/mcp",
];

function findOAuthDiscoveryLocations(serverBlock) {
  return getLocationBlocks(serverBlock.body).filter((location) => {
    return location.spec === OAUTH_DISCOVERY_LOCATION_SPEC;
  });
}

function findLocation(serverBlock, spec) {
  return getLocationBlocks(serverBlock.body).find((location) => {
    return location.spec === spec;
  });
}

test("the OAuth discovery location exists exactly once, in the primary ingress", () => {
  assert.equal(
    findOAuthDiscoveryLocations(primaryServerBlock).length,
    1,
    "the primary ingress must route the OAuth discovery documents exactly once",
  );

  // And nothing else in the whole template routes those paths by name.
  assert.equal(
    stripComments(template).split("well-known/oauth-").length - 1,
    1,
    "exactly one location may name the OAuth discovery documents",
  );
});

test("the OAuth discovery documents are served wherever /mcp is served, and nowhere else", () => {
  /*
   * The documents describe the MCP endpoint, so a server block that does not
   * serve /mcp has no business answering for it: on a customer's status-page
   * domain there is no MCP server to discover. And a block that DOES serve
   * /mcp without them is the bug this location exists to fix.
   */
  for (const serverBlock of serverBlocks) {
    const servesMcp = Boolean(findLocation(serverBlock, "/mcp"));
    const servesDiscovery = findOAuthDiscoveryLocations(serverBlock).length > 0;

    assert.equal(
      servesDiscovery,
      servesMcp,
      "a server block must serve the OAuth discovery documents if and only if it serves /mcp",
    );
  }

  assert.ok(
    findLocation(primaryServerBlock, "/mcp"),
    "the primary ingress must still serve /mcp",
  );
});

test("the OAuth discovery regex covers the two documents, with or without a resource path, and nothing else", () => {
  const pattern = new RegExp(
    locationRegexSource(OAUTH_DISCOVERY_LOCATION_SPEC),
  );

  for (const uri of [
    ...OAUTH_DISCOVERY_PATHS,
    // The suffix is the resource's path; a trailing slash is still the document.
    "/.well-known/oauth-protected-resource/",
    "/.well-known/oauth-authorization-server/",
    "/.well-known/oauth-protected-resource/mcp/",
  ]) {
    assert.ok(pattern.test(uri), `should match ${uri}`);
  }

  for (const uri of [
    // A segment boundary, not a string prefix.
    "/.well-known/oauth-protected-resourceX",
    "/.well-known/oauth-protected-resource.json",
    "/.well-known/oauth-protected-resource-evil",
    "/.well-known/oauth-authorization-serverX",
    "/.well-known/oauth-authorization-servers",
    // Other well-known documents keep going where they went before.
    "/.well-known/openid-configuration",
    "/.well-known/openid-configuration/mcp",
    "/.well-known/mcp.json",
    "/.well-known/assetlinks.json",
    "/.well-known/apple-app-site-association",
    "/.well-known/acme-challenge/token",
    "/.well-known/security.txt",
    "/.well-known/oauth-client",
    "/.well-known/oauth-",
    "/.well-known/",
    "/.well-known",
    // Anchored at the start of the path.
    "/mcp/.well-known/oauth-protected-resource",
    "/x/.well-known/oauth-authorization-server",
    "/api/.well-known/oauth-protected-resource",
    // The dot is a literal dot.
    "/Xwell-known/oauth-protected-resource",
    "/well-known/oauth-protected-resource",
    // nginx's `~` is case-sensitive, and so are these well-known names.
    "/.well-known/OAuth-Protected-Resource",
    "/.WELL-KNOWN/oauth-protected-resource",
  ]) {
    assert.ok(!pattern.test(uri), `should NOT match ${uri}`);
  }
});

test("the OAuth discovery location is case-sensitive", () => {
  // `~*` would also claim /.well-known/OAUTH-PROTECTED-RESOURCE, which the app
  // does not serve; the well-known names are lower-case by registration.
  const specsNamingTheDocuments = getLocationBlocks(primaryServerBlock.body)
    .map((location) => {
      return location.spec;
    })
    .filter((spec) => {
      return spec.includes("oauth-");
    });

  assert.deepEqual(specsNamingTheDocuments, [OAUTH_DISCOVERY_LOCATION_SPEC]);
  assert.ok(
    specsNamingTheDocuments[0].startsWith("~ "),
    "the OAuth discovery location must use the case-sensitive ~ operator",
  );
});

test("nginx location precedence sends the OAuth discovery documents to their own block", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const uri of OAUTH_DISCOVERY_PATHS) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      OAUTH_DISCOVERY_LOCATION_SPEC,
      `${uri} must land in the OAuth discovery location, not in "location /" (the marketing site when billing is on)`,
    );
  }
});

test("the OAuth discovery location does not shadow any other well-known path", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  // The two well-known locations that were already there keep their requests.
  assert.equal(
    resolveLocation(locations, "/.well-known/acme-challenge/some-token").spec,
    "/.well-known/acme-challenge",
  );
  assert.equal(
    resolveLocation(locations, "/.well-known/assetlinks.json").spec,
    "/.well-known/assetlinks.json",
  );

  // Everything else under /.well-known is still the catch-all's, as before.
  for (const uri of [
    "/.well-known/mcp.json",
    "/.well-known/apple-app-site-association",
    "/.well-known/openid-configuration",
    "/.well-known/security.txt",
    "/.well-known/oauth-protected-resourceX",
    "/.well-known/oauth-authorization-servers",
  ]) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      "/",
      `${uri} must keep landing in "location /"`,
    );
  }

  // The copies of the documents under /mcp, and the authorization server
  // itself, were always reachable through /mcp and still are.
  for (const uri of [
    "/mcp",
    "/mcp/.well-known/oauth-protected-resource",
    "/mcp/.well-known/oauth-authorization-server",
    "/mcp/oauth/authorize",
    "/mcp/oauth/token",
    "/mcp/oauth/register",
    "/mcp/oauth/revoke",
    "/mcp/oauth/consent/details",
  ]) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      "/mcp",
      `${uri} must land in location /mcp`,
    );
  }

  // The consent screen is the Accounts app.
  assert.equal(
    resolveLocation(locations, "/accounts/mcp-authorize").spec,
    "/accounts",
  );
});

test("no location that nginx consults first can take the OAuth discovery documents", () => {
  /*
   * nginx tries regex locations in file order and stops at the first match,
   * and a `^~` prefix or an `=` location that matches is chosen without the
   * regexes being tried at all. resolveLocation models all three; they are
   * also ruled out here directly, so this does not rest on the model alone.
   */
  const locations = getLocationBlocks(primaryServerBlock.body);
  const discoveryIndex = locations.findIndex((location) => {
    return location.spec === OAUTH_DISCOVERY_LOCATION_SPEC;
  });

  assert.ok(discoveryIndex >= 0);

  for (const location of locations.slice(0, discoveryIndex)) {
    if (!location.spec.startsWith("~")) {
      continue;
    }

    const earlier = new RegExp(
      locationRegexSource(location.spec),
      location.spec.startsWith("~*") ? "i" : "",
    );

    for (const uri of OAUTH_DISCOVERY_PATHS) {
      assert.ok(
        !earlier.test(uri),
        `the earlier regex location ${location.spec} would take ${uri}`,
      );
    }
  }

  for (const location of locations) {
    const isExact = location.spec.startsWith("=");
    const isNoRegexPrefix = location.spec.startsWith("^~");

    if (!isExact && !isNoRegexPrefix) {
      continue;
    }

    const target = location.spec.replace(/^(=|\^~)\s*/, "").trim();

    for (const uri of OAUTH_DISCOVERY_PATHS) {
      assert.ok(
        isExact ? uri !== target : !uri.startsWith(target),
        `location ${location.spec} pre-empts the OAuth discovery location for ${uri}`,
      );
    }
  }
});

test("the OAuth discovery location proxies to the app whatever billing says", () => {
  const location = findOAuthDiscoveryLocations(primaryServerBlock)[0];

  assert.ok(
    /proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(location.body),
    "the OAuth discovery location must proxy to the app backend",
  );
  assert.deepEqual(
    getDirectives(location.body, "proxy_pass"),
    ["proxy_pass ${BACKEND_APP_TARGET};"],
    "exactly one proxy_pass: the app",
  );

  /*
   * The catch-all it pre-empts splits on $billing_enabled and sends the hosted
   * product's traffic to Home. Copying that split here would be the original
   * bug again: Home has no such documents.
   */
  assert.ok(
    !location.body.includes("$billing_enabled"),
    "the OAuth discovery location must not branch on billing",
  );
  assert.ok(
    !location.body.includes("$backend_home"),
    "the OAuth discovery location must never proxy to Home",
  );
  assert.ok(
    !/\bif\s*\(/.test(location.body),
    "the OAuth discovery location must proxy unconditionally",
  );
});

test("the OAuth discovery location hands the app the path it was asked for", () => {
  /*
   * The app registers these routes at the well-known paths themselves. The
   * other well-known locations rewrite onto /api/...; a rewrite here would
   * send the app a path it does not serve.
   */
  const location = findOAuthDiscoveryLocations(primaryServerBlock)[0];

  assert.deepEqual(getDirectives(location.body, "rewrite"), []);
  assert.deepEqual(getDirectives(location.body, "return"), []);
});

test("the OAuth discovery location proxies exactly like /mcp, the block that serves the rest of the flow", () => {
  /*
   * A regex location wins outright over the prefix locations, so nothing is
   * inherited from "location /": what the request needs has to be stated
   * here. /mcp is the reference - the same app serves both, and a client goes
   * from one to the other in consecutive requests.
   */
  const REQUIRED_PROXY_HEADERS = [
    "proxy_set_header Host $host;",
    "proxy_set_header X-Real-IP $remote_addr;",
    "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
    "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
  ];

  const discovery = findOAuthDiscoveryLocations(primaryServerBlock)[0];
  const mcp = findLocation(primaryServerBlock, "/mcp");

  const discoveryHeaders = getDirectives(discovery.body, "proxy_set_header");
  const mcpHeaders = getDirectives(mcp.body, "proxy_set_header");

  for (const header of REQUIRED_PROXY_HEADERS) {
    assert.ok(
      discoveryHeaders.includes(header),
      `the OAuth discovery location is missing "${header}"`,
    );
    assert.ok(mcpHeaders.includes(header), `/mcp is missing "${header}"`);
  }

  // The same upstream, named the same way.
  assert.deepEqual(
    getDirectives(discovery.body, "set"),
    getDirectives(mcp.body, "set"),
  );
  assert.deepEqual(getDirectives(discovery.body, "set"), [
    "set $backend_app http://${SERVER_APP_HOSTNAME}:${APP_PORT};",
  ]);
  assert.deepEqual(
    getDirectives(discovery.body, "proxy_pass"),
    getDirectives(mcp.body, "proxy_pass"),
  );
  assert.deepEqual(
    getDirectives(discovery.body, "resolver"),
    getDirectives(mcp.body, "resolver"),
  );
  assert.ok(
    /resolver\s+\$\{NGINX_RESOLVER\}/.test(discovery.body),
    "the OAuth discovery location must carry the resolver like every other proxying location",
  );
  assert.deepEqual(getDirectives(discovery.body, "proxy_http_version"), [
    "proxy_http_version 1.1;",
  ]);
});

test("the OAuth discovery location takes none of /mcp's streaming settings", () => {
  /*
   * /mcp holds a connection open for a day and switches buffering off for
   * Server-Sent Events. A discovery document is a few hundred bytes of JSON:
   * it is buffered and it times out like any other request.
   */
  const location = findOAuthDiscoveryLocations(primaryServerBlock)[0];

  for (const directive of [
    "proxy_read_timeout",
    "proxy_send_timeout",
    "proxy_buffering",
    "proxy_cache",
    "chunked_transfer_encoding",
    "client_max_body_size",
  ]) {
    assert.deepEqual(
      getDirectives(location.body, directive),
      [],
      `the OAuth discovery location should not set ${directive}`,
    );
  }
});

test("the OAuth discovery location is logged and cached like an ordinary request", () => {
  /*
   * Nothing in these URLs is a credential, so there is no reason to keep them
   * out of the logs (that exception is the calendar feed's alone), and the
   * app sets the documents' Cache-Control itself.
   */
  const location = findOAuthDiscoveryLocations(primaryServerBlock)[0];

  assert.deepEqual(getDirectives(location.body, "access_log"), []);
  assert.deepEqual(getDirectives(location.body, "error_log"), []);
  assert.deepEqual(getDirectives(location.body, "add_header"), []);
  assert.deepEqual(getDirectives(location.body, "proxy_hide_header"), []);
});

test("the well-known locations that were already there are unchanged", () => {
  const acme = findLocation(primaryServerBlock, "/.well-known/acme-challenge");

  assert.ok(acme, "the primary ingress lost its ACME challenge location");
  assert.deepEqual(getDirectives(acme.body, "rewrite"), [
    "rewrite ^/\\.well-known/acme-challenge(.*)$ /api/acme-challenge/.well-known$1 break;",
  ]);
  assert.ok(/proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(acme.body));

  const assetLinks = findLocation(
    primaryServerBlock,
    "/.well-known/assetlinks.json",
  );

  assert.ok(
    assetLinks,
    "the primary ingress lost its assetlinks.json location",
  );
  assert.deepEqual(getDirectives(assetLinks.body, "proxy_pass"), [
    "proxy_pass $backend_home;",
  ]);

  // Status-page domains answer ACME through the status-page API, and only
  // the plaintext server does: that is where the challenge is fetched.
  const statusPageWellKnown = serverBlocks
    .filter((block) => {
      return block !== primaryServerBlock;
    })
    .map((block) => {
      return findLocation(block, "/.well-known");
    })
    .filter(Boolean);

  assert.equal(statusPageWellKnown.length, 1);
  assert.deepEqual(getDirectives(statusPageWellKnown[0].body, "rewrite"), [
    "rewrite ^/\\.well-known(.*)$ /api/status-page/.well-known$1 break;",
  ]);
});

// ---------------------------------------------------------------------------
// /workflows and /runbooks: the marketing site's short addresses
// ---------------------------------------------------------------------------

/*
 * Home redirects /workflows and /runbooks to /product/workflows and
 * /product/runbooks (Home/Routes.ts). `location /workflow` and
 * `location /runbook` are prefixes of those two paths, so nginx used to send
 * them to the app, which has no such route and answered with a JSON 404. An
 * exact location for each hands them back to wherever `location /` sends the
 * marketing site, without moving anything the app serves.
 */
const MARKETING_ALIASES = [
  {
    alias: "/workflows",
    product: "/product/workflows",
    appPrefix: "/workflow",
  },
  { alias: "/runbooks", product: "/product/runbooks", appPrefix: "/runbook" },
  {
    alias: "/status-page",
    product: "/product/status-page",
    appPrefix: "/status-page",
  },
];

/** A location's directives, one per line, with comments and indentation gone. */
function directivesOf(location) {
  return stripComments(location.body)
    .split("\n")
    .map((line) => {
      return line.trim().replace(/\s+/g, " ");
    })
    .filter(Boolean);
}

function findAliasLocation(alias) {
  return getLocationBlocks(primaryServerBlock.body).find((location) => {
    return location.spec === `= ${alias}`;
  });
}

test("the primary ingress has one exact location for each marketing alias", () => {
  for (const { alias } of MARKETING_ALIASES) {
    assert.equal(
      getLocationBlocks(primaryServerBlock.body).filter((location) => {
        return location.spec === `= ${alias}`;
      }).length,
      1,
      `the primary ingress must have exactly one "location = ${alias}"`,
    );
  }
});

test("the status-page servers are left as they were", () => {
  // They have no /workflow or /runbook prefix for the aliases to escape from.
  for (const serverBlock of serverBlocks) {
    if (serverBlock === primaryServerBlock) {
      continue;
    }

    for (const location of getLocationBlocks(serverBlock.body)) {
      assert.ok(
        !location.spec.startsWith("="),
        `a status-page server gained an exact location: ${location.spec}`,
      );
      assert.ok(
        !/^\/(workflow|runbook)/.test(location.spec),
        `a status-page server gained ${location.spec}`,
      );
    }
  }
});

test("nginx location precedence sends each marketing alias to its own block", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const { alias } of MARKETING_ALIASES) {
    assert.equal(
      resolveLocation(locations, alias).spec,
      `= ${alias}`,
      `${alias} must not fall into a prefix location that sends it to the app`,
    );
  }
});

test("each marketing alias is proxied exactly like location /", () => {
  /*
   * Home when billing is enabled, the app otherwise: the address goes where
   * every other page of the marketing site goes, with the same headers.
   */
  const catchAll = getLocationBlocks(primaryServerBlock.body).find(
    (location) => {
      return location.spec === "/";
    },
  );

  assert.ok(catchAll, "the primary ingress lost location /");
  assert.ok(
    directivesOf(catchAll).includes("proxy_pass $backend_home;"),
    "the premise: location / sends the marketing site to Home",
  );

  for (const { alias } of MARKETING_ALIASES) {
    assert.deepEqual(
      directivesOf(findAliasLocation(alias)),
      directivesOf(catchAll),
    );
  }
});

test("the marketing alias locations leave the redirect itself to Home", () => {
  /*
   * Home keeps the query string a paid click carries and answers with a
   * relative Location. A `return 301` here would need the query carried by
   * hand, and nginx would name its own listen port in an absolute Location.
   */
  for (const { alias } of MARKETING_ALIASES) {
    const location = findAliasLocation(alias);

    for (const directive of ["return", "rewrite", "add_header", "access_log"]) {
      assert.deepEqual(
        getDirectives(location.body, directive),
        [],
        `location = ${alias} should not carry ${directive}`,
      );
    }
  }

  const homeRedirects = fs.readFileSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "..",
      "rust",
      "crates",
      "ou-home",
      "src",
      "redirects.rs",
    ),
    "utf8",
  );

  for (const { alias, product } of MARKETING_ALIASES) {
    assert.ok(
      new RegExp(`\\(\\s*"${alias}",\\s*"${product}",?\\s*\\)`).test(
        homeRedirects,
      ),
      `Home must answer ${alias} with a 301 to ${product}`,
    );
  }
});

/*
 * The micro-cache's location: what the status page app reads of a page, with
 * GET - the overview, summary, settings, SEO data and badge, and since #12391
 * each tab's list and each item's page.
 */
const STATUS_PAGE_MICRO_CACHE_SPEC =
  "~ ^/status-page-api/(overview|summary|master-page|seo|badge|incidents|episodes|announcements|scheduled-maintenance-events)/";

test("everything the status page app serves still reaches it", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const [uri, spec] of [
    ["/status-page/", "/status-page"],
    ["/status-page/6a7b", "/status-page"],
    ["/status-page/6a7b/incidents", "/status-page"],
    ["/status-page/dist/Index.js", "/status-page"],
    ["/status-page-api/overview/6a7b", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/master-page/6a7b", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/incidents/6a7b", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/incidents/6a7b/8c9d", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/episodes/6a7b", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/episodes/6a7b/8c9d", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/announcements/6a7b", STATUS_PAGE_MICRO_CACHE_SPEC],
    ["/status-page-api/announcements/6a7b/8c9d", STATUS_PAGE_MICRO_CACHE_SPEC],
    [
      "/status-page-api/scheduled-maintenance-events/6a7b",
      STATUS_PAGE_MICRO_CACHE_SPEC,
    ],
    [
      "/status-page-api/scheduled-maintenance-events/6a7b/8c9d",
      STATUS_PAGE_MICRO_CACHE_SPEC,
    ],
    // Everything else under /status-page-api/ reaches the app as before.
    ["/status-page-api/subscribe/email", "/status-page-api/"],
    ["/status-page-api/domain", "/status-page-api/"],
    ["/status-page-api/uptime/6a7b", "/status-page-api/"],
    ["/status-page-api/logo/6a7b", "/status-page-api/"],
  ]) {
    assert.equal(resolveLocation(locations, uri).spec, spec, uri);
  }
});

/*
 * The status page micro-cache's locations, one in each server block, as the
 * template writes them between its BEGIN/END status-page-proxy-cache marks.
 */
function statusPageMicroCacheLocations() {
  return serverBlocks.flatMap((block) => {
    return getLocationBlocks(block.body).filter((location) => {
      return getDirectives(location.body, "proxy_cache").includes(
        "proxy_cache status_page_cache;",
      );
    });
  });
}

/*
 * A kept answer is served stale on the app's errors, and within the app's
 * own stale-while-revalidate - never while "updating": an answer the app no
 * longer lets anyone keep (a page made private) never replaces the stale
 * copy, so every visitor was served the page's public answer for as long as
 * it kept being read (#12391; StatusPageMicroCache.test.js asks a real nginx).
 */
test("the status page micro-cache serves a stale answer on errors only, never while updating, in every server block", () => {
  const locations = statusPageMicroCacheLocations();

  // The two status page servers (7849, 7850) and the primary.
  assert.equal(locations.length, 3);

  for (const location of locations) {
    assert.equal(location.spec, STATUS_PAGE_MICRO_CACHE_SPEC);
    assert.deepEqual(getDirectives(location.body, "proxy_cache_use_stale"), [
      "proxy_cache_use_stale error timeout http_500 http_502 http_503 http_504;",
    ]);
    /*
     * Only what the app's Cache-Control lets a cache keep: none of its
     * headers ignored, and no proxy_cache_valid of its own, so an answer
     * that says nothing is kept for no one (StatusPageMicroCache.test.js
     * asks a real nginx).
     */
    assert.deepEqual(getDirectives(location.body, "proxy_ignore_headers"), []);
    assert.deepEqual(getDirectives(location.body, "proxy_cache_valid"), []);
    assert.deepEqual(getDirectives(location.body, "proxy_cache_methods"), [
      "proxy_cache_methods GET HEAD;",
    ]);
    assert.deepEqual(getDirectives(location.body, "proxy_cache_key"), [
      'proxy_cache_key "$scheme$host$request_uri";',
    ]);
    assert.deepEqual(getDirectives(location.body, "proxy_no_cache"), [
      "proxy_no_cache $http_authorization;",
    ]);
  }

  // The plain-HTTP custom-domain status page server redirects to HTTPS when
  // billing is enabled (matching its sibling /status-page-api locations), while
  // the HTTPS and primary server blocks do not. Aside from that HTTP-only
  // redirect, all three micro-cache location blocks stay identical.
  const HTTP_BILLING_REDIRECT_PATTERN =
    /\n\s*if \(\$billing_enabled = true\) \{\n\s*return 301 https:\/\/\$host\$request_uri;\n\s*\}\n/;
  assert.match(locations[0].body, HTTP_BILLING_REDIRECT_PATTERN);
  assert.doesNotMatch(locations[1].body, HTTP_BILLING_REDIRECT_PATTERN);
  assert.doesNotMatch(locations[2].body, HTTP_BILLING_REDIRECT_PATTERN);

  assert.equal(
    new Set(
      locations.map((location) => {
        const normalizedBody = location.body.replace(
          HTTP_BILLING_REDIRECT_PATTERN,
          "\n",
        );
        return `${location.spec}\n${normalizedBody}`;
      }),
    ).size,
    1,
  );
});

test("everything the app serves under /workflow and /runbook still reaches it", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const [uri, spec] of [
    ["/workflow", "/workflow"],
    ["/workflow/", "/workflow"],
    ["/workflow/manual/run/6a7b", "/workflow"],
    ["/workflow/run-step/6a7b", "/workflow"],
    ["/workflow/model-schema/Incident", "/workflow"],
    ["/workflow/step-samples/6a7b", "/workflow"],
    ["/workflow/update/6a7b", "/workflow"],
    ["/runbook", "/runbook"],
    ["/runbook/run/6a7b", "/runbook"],
    ["/runbook/execution/6a7b/cancel", "/runbook"],
    ["/runbook-agent-ingest/heartbeat", "/runbook-agent-ingest"],
    ["/runner-ingest/heartbeat", "/runner-ingest"],
    // Only the two exact addresses moved; anything under them is as it was.
    ["/workflows/", "/workflow"],
    ["/workflows/6a7b", "/workflow"],
    ["/runbooks/", "/runbook"],
    ["/runbooks/6a7b", "/runbook"],
  ]) {
    assert.equal(resolveLocation(locations, uri).spec, spec, uri);
  }

  for (const { appPrefix } of MARKETING_ALIASES) {
    const location = getLocationBlocks(primaryServerBlock.body).find(
      (candidate) => {
        return candidate.spec === appPrefix;
      },
    );

    assert.ok(location, `the primary ingress lost location ${appPrefix}`);
    assert.ok(/proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(location.body));
  }
});

// ---------------------------------------------------------------------------
// /files/: the old addresses of the compliance PDFs
// ---------------------------------------------------------------------------

/*
 * Home redirects /files/soc-3.pdf and the other compliance PDFs it once
 * published to the pages of its legal center (Home/Utils/LegacyRedirects.ts).
 * `location /file`, the app's file API, is a prefix of /files/, so nginx sent
 * them to the app as /api/files/..., which answered with a JSON 404. A
 * `^~ /files/` location hands them back to wherever `location /` sends the
 * marketing site.
 */
const LEGACY_FILES_SPEC = "^~ /files/";

/** Every { from, to } in Home's legacy redirect table, read from its Rust source. */
function readLegacyRedirects() {
  const source = fs.readFileSync(
    path.join(
      NGINX_DIRECTORY,
      "..",
      "..",
      "rust",
      "crates",
      "ou-home",
      "src",
      "redirects.rs",
    ),
    "utf8",
  );

  const tables = [
    /pub const LEGACY_REDIRECTS:\s*&\[\(&str,\s*&str\)\]\s*=\s*&\[([\s\S]*?)\];/.exec(
      source,
    ),
    /pub const LEGACY_REDIRECT_SECTIONS:\s*&\[\(&str,\s*&str\)\]\s*=\s*&\[([\s\S]*?)\];/.exec(
      source,
    ),
  ];

  assert.ok(
    tables.every(Boolean),
    "read no LEGACY_REDIRECTS / LEGACY_REDIRECT_SECTIONS from rust/crates/ou-home/src/redirects.rs",
  );

  const redirects = tables.flatMap((table) => {
    return Array.from(
      table[1].matchAll(/\(\s*"([^"]+)",\s*"([^"]+)",?\s*\)/g),
      (match) => {
        return { from: match[1], to: match[2] };
      },
    );
  });

  // A table this reads only part of would let the tests below pass vacuously.
  assert.ok(
    redirects.length >= 20,
    `read only ${redirects.length} entries from ou-home/src/redirects.rs`,
  );

  return redirects;
}

function findCatchAllLocation() {
  const catchAll = getLocationBlocks(primaryServerBlock.body).find(
    (location) => {
      return location.spec === "/";
    },
  );

  assert.ok(catchAll, "the primary ingress lost location /");

  return catchAll;
}

function findLegacyFilesLocation() {
  return getLocationBlocks(primaryServerBlock.body).find((location) => {
    return location.spec === LEGACY_FILES_SPEC;
  });
}

test("the primary ingress has one location for the old /files/ addresses", () => {
  assert.equal(
    getLocationBlocks(primaryServerBlock.body).filter((location) => {
      return location.spec === LEGACY_FILES_SPEC;
    }).length,
    1,
    `the primary ingress must have exactly one "location ${LEGACY_FILES_SPEC}"`,
  );

  for (const serverBlock of serverBlocks) {
    if (serverBlock === primaryServerBlock) {
      continue;
    }

    assert.ok(
      !getLocationBlocks(serverBlock.body).some((location) => {
        return location.spec.includes("/files");
      }),
      "a status-page server gained a /files location",
    );
  }
});

test("every address Home's legacy redirects move reaches the marketing site", () => {
  /*
   * Home can answer these only if nginx sends them where it sends the rest
   * of the marketing site: to `location /` itself, or to a block that
   * proxies exactly like it. A prefix location of the app's that happens to
   * start the same way (as /file starts /files/) would hide them.
   */
  const locations = getLocationBlocks(primaryServerBlock.body);
  const catchAll = findCatchAllLocation();

  for (const { from } of readLegacyRedirects()) {
    const location = resolveLocation(locations, from);

    assert.deepEqual(
      directivesOf(location),
      directivesOf(catchAll),
      `${from} lands in "location ${location.spec}", which does not send it to the marketing site`,
    );
  }
});

test("the /files/ location is proxied exactly like location /", () => {
  const location = findLegacyFilesLocation();

  assert.ok(location, `the primary ingress lost location ${LEGACY_FILES_SPEC}`);
  assert.ok(
    directivesOf(findCatchAllLocation()).includes("proxy_pass $backend_home;"),
    "the premise: location / sends the marketing site to Home",
  );
  assert.deepEqual(
    directivesOf(location),
    directivesOf(findCatchAllLocation()),
  );
});

test("the /files/ location leaves the redirects themselves to Home", () => {
  const location = findLegacyFilesLocation();

  for (const directive of ["return", "rewrite", "add_header", "access_log"]) {
    assert.deepEqual(
      getDirectives(location.body, directive),
      [],
      `location ${LEGACY_FILES_SPEC} should not carry ${directive}`,
    );
  }

  // The addresses this location exists for, and where Home sends each.
  assert.deepEqual(
    readLegacyRedirects().filter(({ from }) => {
      return from.startsWith("/files/");
    }),
    [
      { from: "/files/soc-3.pdf", to: "/legal/soc-3" },
      { from: "/files/pci.pdf", to: "/legal/pci" },
      { from: "/files/iso-27001.pdf", to: "/legal/iso-27001" },
      { from: "/files/iso-27017.pdf", to: "/legal/iso-27017" },
      { from: "/files/iso-27018.pdf", to: "/legal/iso-27018" },
    ],
  );
});

test("everything the app serves under /file still reaches it", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const [uri, spec] of [
    ["/file", "/file"],
    ["/file/", "/file"],
    ["/file/6a7b", "/file"],
    ["/file/image/6a7b", "/file"],
    // Only the /files/ directory moved; the rest of what /file caught has not.
    ["/files", "/file"],
    ["/filesystem", "/file"],
    ["/files/soc-3.pdf", LEGACY_FILES_SPEC],
    ["/files/iso-27018.pdf", LEGACY_FILES_SPEC],
    ["/files/", LEGACY_FILES_SPEC],
  ]) {
    assert.equal(resolveLocation(locations, uri).spec, spec, uri);
  }

  const fileLocation = locations.find((location) => {
    return location.spec === "/file";
  });

  assert.ok(fileLocation, "the primary ingress lost location /file");
  assert.deepEqual(getDirectives(fileLocation.body, "rewrite"), [
    "rewrite ^/file(.*)$ /api/file$1 break;",
  ]);
  assert.ok(
    /proxy_pass\s+\$\{BACKEND_APP_TARGET\}\s*;/.test(fileLocation.body),
  );
});

// ---------------------------------------------------------------------------
// /demo: the demo page's short addresses
// ---------------------------------------------------------------------------

/*
 * Home answers oneuptime.com/demo, and the other addresses people type for
 * the demo page, with a 301 to /enterprise/demo (Home/Utils/DemoPage.ts),
 * keeping the campaign's query string. It can only do that if nginx sends
 * them where it sends the rest of the marketing site: to `location /`
 * itself, or to a block that proxies exactly like it. A prefix location of
 * the app's that happened to start the same way would answer instead, as
 * `location /workflow` answered /workflows and `location /file` answered
 * /files/, and so would a `return` of nginx's own, which drops the query.
 * NginxTemplateRender.test.js sends the same addresses through a real nginx.
 */
test("every short address of the demo page reaches the marketing site", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const catchAll = findCatchAllLocation();

  assert.ok(
    directivesOf(catchAll).includes("proxy_pass $backend_home;"),
    "the premise: location / sends the marketing site to Home",
  );

  for (const shortPath of readDemoAddresses().shortPaths) {
    // Home answers each with and without a trailing slash.
    for (const uri of [shortPath, `${shortPath}/`]) {
      const location = resolveLocation(locations, uri);

      assert.deepEqual(
        directivesOf(location),
        directivesOf(catchAll),
        `${uri} lands in "location ${location.spec}", which does not send it to the marketing site`,
      );
    }
  }
});

test("the demo page itself reaches the marketing site", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const catchAll = findCatchAllLocation();
  const { pagePath } = readDemoAddresses();

  assert.equal(pagePath, "/enterprise/demo");

  for (const uri of [pagePath, `${pagePath}/`]) {
    const location = resolveLocation(locations, uri);

    assert.deepEqual(
      directivesOf(location),
      directivesOf(catchAll),
      `${uri} lands in "location ${location.spec}", which does not send it to the marketing site`,
    );
  }
});

/*
 * The scheme the visitor used reaches the app, so the app can keep the
 * visitor's cookies on HTTPS (Secure) whenever the browser is on HTTPS:
 * Common/Server/Utils/RequestTransport.ts reads it, as Express's req.secure.
 *
 * Every proxying location forwards $visitor_scheme: nginx's own $scheme
 * (https where this ingress ended TLS), raised to https when the proxy in
 * front of this one - a CDN, a load balancer, the operator's own TLS proxy -
 * said the visitor used https. Before, that https was overwritten with this
 * hop's http, and the app took every visitor behind such a proxy for a
 * plain-HTTP one.
 *
 * /notification keeps its own passthrough ($forwarded_proto): Twilio signs
 * the exact URL it called, so that location hands on whatever scheme the
 * proxy in front reported, http included.
 */
const VISITOR_SCHEME_MAP_PATTERN =
  /^map\s+\$http_x_forwarded_proto\s+\$visitor_scheme\s*\{([^}]*)\}/m;

function visitorSchemeMapEntries() {
  const match = VISITOR_SCHEME_MAP_PATTERN.exec(stripComments(template));

  assert.ok(
    match,
    "expected a map from $http_x_forwarded_proto to $visitor_scheme",
  );

  return match[1]
    .split(";")
    .map((entry) => {
      return entry.trim().replace(/\s+/g, " ");
    })
    .filter((entry) => {
      return entry.length > 0;
    });
}

// The one regex key of the map, as JavaScript reads it (the same PCRE subset).
function visitorSchemeClaimPattern() {
  const regexEntries = visitorSchemeMapEntries().filter((entry) => {
    return entry.startsWith('"~');
  });

  assert.equal(regexEntries.length, 1, "expected exactly one regex key");

  const keyMatch = /^"~(\*?)(.+)" (\S+)$/.exec(regexEntries[0]);

  assert.ok(keyMatch, `could not read the map entry ${regexEntries[0]}`);
  assert.equal(keyMatch[1], "*", "the https claim must match in any case");
  assert.equal(keyMatch[3], "https", "a matching claim must map to https");

  return new RegExp(keyMatch[2], "i");
}

test("the visitor's scheme defaults to the scheme of the hop into this ingress", () => {
  const entries = visitorSchemeMapEntries();

  assert.deepEqual(
    entries.filter((entry) => {
      return entry.startsWith("default ");
    }),
    ["default $scheme"],
  );

  // A default and the https claim - nothing a caller sends maps to http.
  assert.equal(entries.length, 2, `unexpected map entries: ${entries}`);
  assert.ok(
    entries.every((entry) => {
      return !/ http$/.test(entry);
    }),
    "no entry may map a claim to http",
  );
});

test("only an https claim, first in the list, raises the visitor's scheme to https", () => {
  const claim = visitorSchemeClaimPattern();

  for (const value of [
    "https",
    "HTTPS",
    "Https",
    " https ",
    "https, http",
    "https,http",
    "https , http",
  ]) {
    assert.ok(claim.test(value), `"${value}" is the visitor using https`);
  }

  for (const value of [
    "",
    "http",
    "http, https",
    "httpss",
    "xhttps",
    "https-ish",
    "wss",
    "ws",
  ]) {
    assert.ok(!claim.test(value), `"${value}" is not the visitor using https`);
  }

  // Linear in the length of what a caller sends.
  const long = `https${" ".repeat(200000)}x`;
  const startedAt = Date.now();

  assert.ok(!claim.test(long));
  assert.ok(Date.now() - startedAt < 2000, "the claim pattern must be linear");
});

test("every proxying location forwards the visitor's scheme", () => {
  const forwarding = [];

  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      const headers = getDirectives(location.body, "proxy_set_header").filter(
        (header) => {
          return header.startsWith("proxy_set_header X-Forwarded-Proto ");
        },
      );

      if (!/proxy_pass|grpc_pass/.test(location.body)) {
        continue;
      }

      forwarding.push(location.spec);

      if (/grpc_pass/.test(location.body)) {
        continue;
      }

      assert.deepEqual(
        headers,
        ["proxy_set_header X-Forwarded-Proto $visitor_scheme;"],
        `location ${location.spec} must forward the visitor's scheme`,
      );
    }
  }

  // Every server block, and the locations that set sign-in cookies among them.
  assert.ok(forwarding.length > 60, `only ${forwarding.length} locations`);
  for (const spec of [
    "/identity",
    "/api",
    "/accounts",
    "/dashboard",
    "/status-page-identity-api/",
    "/status-page-sso-api/",
    "/status-page-oidc-api/",
    "/public-dashboard-api/",
  ]) {
    assert.ok(forwarding.includes(spec), `${spec} is not forwarded`);
  }

  assert.ok(
    !/X-Forwarded-Proto\s+\$scheme\s*;/.test(stripComments(template)),
    "no location may forward nginx's own $scheme in place of the visitor's",
  );
});

/*
 * The app tells its own address (HOST) from a status page's or a dashboard's
 * custom domain by the Host header this ingress passes on - never by
 * X-Forwarded-Host, which a caller writes. An installation with
 * HTTP_PROTOCOL=https keeps the cookies of HOST on HTTPS (Secure) and tells
 * browsers to stay on HTTPS for it (Strict-Transport-Security) by that Host
 * alone, even behind a proxy that never says the visitor used https
 * (Common/Server/Utils/RequestTransport.ts). So every location that serves
 * the routes that write sign-in cookies passes on the Host the browser asked
 * for. `proxy_set_header Host $server_name` there would hand the app this
 * server's first name ("localhost") for every request, and those cookies
 * would quietly lose Secure.
 */
const SIGN_IN_COOKIE_ADDRESSES = {
  // The installation's own address.
  primary: [
    "/",
    "/files/legal/privacy.pdf",
    "/workflows",
    "/runbooks",
    "/status-page",
    "/identity/login",
    "/identity/refresh-token",
    "/identity/logout",
    "/identity/passkey-login-options",
    "/identity/microsoft/callback",
    "/identity/google/callback",
    "/identity/oidc-callback/project/provider",
    "/identity/global-sso/x",
    "/identity/status-page-oidc-callback/page/provider",
    "/api/identity/login",
    "/api/marketplace/aws/register",
    "/accounts/login",
    "/dashboard/x",
    "/status-page/x",
    "/status-page-api/x",
    "/status-page-identity-api/login/x",
    "/status-page-sso-api/x",
    "/status-page-oidc-api/x",
    "/public-dashboard/x",
    "/public-dashboard-api/x",
    "/mcp",
  ],
  // A status page's or a dashboard's custom domain, on either port.
  statusPage: [
    "/",
    "/status-page-api/x",
    "/status-page-identity-api/login/x",
    "/status-page-sso-api/x",
    "/status-page-oidc-api/x",
    "/public-dashboard-api/x",
  ],
};

test("every location that writes sign-in cookies passes on the Host the browser asked for", () => {
  const statusPageServerBlocks = serverBlocks.filter((block) => {
    return block !== primaryServerBlock;
  });

  assert.equal(statusPageServerBlocks.length, 2);

  const blocksAndAddresses = [
    [primaryServerBlock, SIGN_IN_COOKIE_ADDRESSES.primary],
    ...statusPageServerBlocks.map((block) => {
      return [block, SIGN_IN_COOKIE_ADDRESSES.statusPage];
    }),
  ];

  for (const [serverBlock, addresses] of blocksAndAddresses) {
    const locations = getLocationBlocks(serverBlock.body);

    for (const address of addresses) {
      const location = resolveLocation(locations, address);

      assert.ok(location, `nothing serves ${address}`);
      assert.ok(
        /proxy_pass/.test(location.body),
        `${address} is not proxied to the app`,
      );
      assert.deepEqual(
        getDirectives(location.body, "proxy_set_header").filter((header) => {
          return header.startsWith("proxy_set_header Host ");
        }),
        ["proxy_set_header Host $host;"],
        `${address} (location ${location.spec}) must pass on the browser's Host`,
      );
    }
  }
});

test("no location hands the app a Host the caller wrote in X-Forwarded-Host", () => {
  for (const serverBlock of serverBlocks) {
    for (const location of getLocationBlocks(serverBlock.body)) {
      for (const header of getDirectives(location.body, "proxy_set_header")) {
        assert.ok(
          !/^proxy_set_header Host \$http_x_forwarded_host;$/i.test(header),
          `location ${location.spec} passes on a caller's X-Forwarded-Host as Host`,
        );
      }
    }
  }
});

// ---------------------------------------------------------------------------
// The agents' install scripts: /install/<agent>
// ---------------------------------------------------------------------------

/*
 * Every OneUptime serves its agents' install scripts, and the files they
 * download, from its own image (packages/App/FeatureSet/Install):
 * https://oneuptime.com/install/proxmox-agent. On OneUptime Cloud
 * (BILLING_ENABLED=true) "location /" is the marketing Home service, which
 * has no such files, so /install/ needs its own location that reaches the
 * app whatever billing says. /install.sh is Home's installer of OneUptime
 * itself and must stay where it is.
 */
const INSTALL_LOCATION_SPEC = "/install/";

test("the primary ingress sends /install/ to the app whatever billing says", () => {
  const location = getLocationBlocks(primaryServerBlock.body).find((block) => {
    return block.spec === INSTALL_LOCATION_SPEC;
  });

  assert.ok(location, "the primary ingress has no location /install/");
  assert.deepEqual(getDirectives(location.body, "proxy_pass"), [
    "proxy_pass ${BACKEND_APP_TARGET};",
  ]);
  assert.ok(
    !/\$billing_enabled/.test(location.body),
    "/install/ must not depend on billing: Home has no install scripts",
  );
  assert.ok(
    !hasDirective(location.body, "rewrite"),
    "/install/ is not rewritten",
  );

  for (const header of [
    "proxy_set_header Host $host;",
    "proxy_set_header X-Real-IP $remote_addr;",
    "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
    "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
  ]) {
    assert.ok(
      getDirectives(location.body, "proxy_set_header").includes(header),
      `/install/ lost ${header}`,
    );
  }
});

test("nginx picks /install/ for a script and its files, and leaves /install.sh to Home", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const uri of [
    "/install/proxmox-agent",
    "/install/proxmox-agent/",
    "/install/database-agent/configs/postgresql.yaml",
    "/install/kubernetes-agent/troubleshoot.sh",
    "/install/unknown",
  ]) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      INSTALL_LOCATION_SPEC,
      `${uri} must reach the app's install scripts`,
    );
  }

  for (const uri of ["/install.sh", "/installation", "/install"]) {
    assert.equal(
      resolveLocation(locations, uri).spec,
      "/",
      `${uri} must stay with "location /"`,
    );
  }
});
