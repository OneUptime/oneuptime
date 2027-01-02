/**
 * OneUptime is temporarily unavailable (#12798).
 *
 * With every App pod unready - Postgres or Valkey away on Helm, the App
 * restarting - nginx had nowhere to send a request and answered with its
 * own bare 502 page, and a browser showed "502 Bad Gateway nginx". Now the
 * primary server sends nginx's own errors (502, 503, 504) to a page that
 * says OneUptime is temporarily unavailable and tries again by itself every
 * 10 seconds, as the App's own page does while it starts (StartupGate), and
 * an API client, a probe or a collector gets JSON that says so, with
 * Retry-After. Each keeps nginx's own status - 502, 503 or 504 - as
 * error_page without "=" does, which the tests that run a real nginx read
 * (FrontendFilesRevalidate, RequestIdPropagation, StaticAssetCache and
 * others); its Cache-Control is the frontends' no-store.
 *
 * Only nginx's own errors: proxy_intercept_errors stays off, so an answer of
 * the App - its 503 with Retry-After while ClickHouse is away among them -
 * reaches the caller as the App sent it.
 */
const assert = require("node:assert/strict");
const test = require("node:test");

const {
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  readTemplate,
  stripComments,
} = require("./NginxConfigParser");

const template = readTemplate();
const serverBlocks = getServerBlocks(template);

const primaryServerBlock = serverBlocks.find((block) => {
  return /server_name\s+localhost\s+ingress/.test(block.body);
});

function getNamedLocation(name) {
  return getLocationBlocks(primaryServerBlock.body).find((location) => {
    return location.spec === name;
  });
}

/*
 * The text a location's `return 503 '...';` sends, read whole. nginx sends it
 * with the error's own status: error_page without "=" keeps it.
 */
function getReturnedText(location) {
  const match = stripComments(location.body).match(/return\s+503\s+'([^']*)';/);

  assert.ok(match, "the location answers 503 with a text of its own");

  return match[1];
}

test("nginx's own 502, 503 and 504 go where the caller's Accept says, each keeping its status", () => {
  // No "=": the answer keeps nginx's own status.
  assert.deepEqual(getDirectives(primaryServerBlock.body, "error_page"), [
    "error_page 502 503 504 $oneuptime_unavailable_answer;",
  ]);

  const map = stripComments(template).match(
    /map\s+\$http_accept\s+\$oneuptime_unavailable_answer\s*\{([^}]*)\}/,
  );

  assert.ok(map, "a map from the caller's Accept to the answer");
  assert.match(map[1], /default\s+@oneuptime_unavailable_json;/);
  assert.match(map[1], /"~\*text\/html"\s+@oneuptime_unavailable_page;/);
});

test("the App's own answers are never replaced: its 503 with Retry-After reaches the caller", () => {
  assert.deepEqual(getDirectives(template, "proxy_intercept_errors"), []);
});

test("only the primary server: a status page's own domain keeps what it had", () => {
  for (const block of serverBlocks) {
    if (block === primaryServerBlock) {
      continue;
    }

    const ofFailures = getDirectives(block.body, "error_page").filter(
      (directive) => {
        // No failure: it hands a request with a key in it to another location
        // (KeysStayOutOfTheLogs.test.js).
        return directive !== "error_page 418 = @no_error_line;";
      },
    );

    assert.deepEqual(ofFailures, []);
  }
});

test("a person's browser: a page that says so and tries again every 10 seconds", () => {
  const location = getNamedLocation("@oneuptime_unavailable_page");

  assert.ok(location);
  assert.deepEqual(getDirectives(location.body, "default_type"), [
    "default_type text/html;",
  ]);
  assert.deepEqual(getDirectives(location.body, "add_header"), [
    "add_header Retry-After 10 always;",
    'add_header Cache-Control "no-cache, no-store, must-revalidate" always;',
  ]);

  const page = getReturnedText(location);

  assert.match(page, /<meta http-equiv="refresh" content="10">/);
  assert.match(page, /<title>OneUptime is temporarily unavailable<\/title>/);
  assert.match(
    page,
    /OneUptime is temporarily unavailable\. This page tries again by itself every 10 seconds\./,
  );
  // Its address can hold a key: a sign-in link opened while the App restarts.
  // Asking for the icon, the browser would name the page.
  assert.match(page, /<head>.*<meta name="referrer" content="no-referrer">/);
  // Read as written by nginx, envsubst and this parser alike.
  assert.doesNotMatch(page, /[#${}]/);
});

test("everything else: JSON that says so, with Retry-After", () => {
  const location = getNamedLocation("@oneuptime_unavailable_json");

  assert.ok(location);
  assert.deepEqual(getDirectives(location.body, "default_type"), [
    "default_type application/json;",
  ]);
  assert.deepEqual(getDirectives(location.body, "add_header"), [
    "add_header Retry-After 10 always;",
    'add_header Cache-Control "no-cache, no-store, must-revalidate" always;',
  ]);
  assert.deepEqual(JSON.parse(getReturnedText(location)), {
    error: "OneUptime is temporarily unavailable. Try again in a few seconds.",
  });
});
