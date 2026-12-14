/**
 * Addresses the marketing site (packages/Home) redirects, read from Home's
 * own source, for the ingress tests that check nginx hands them to Home: a
 * redirect Home answers is only reached if nginx sends the address where it
 * sends the rest of the marketing site.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");

const DEMO_PAGE_SOURCE = path.join(
  NGINX_DIRECTORY,
  "..",
  "..",
  "rust",
  "crates",
  "ou-home",
  "src",
  "redirects.rs",
);

const DEMO_PAGE_PATH = "/enterprise/demo";

/**
 * The demo page and every short address in `ou-home`'s `EXPLICIT_REDIRECTS`
 * that redirects to it (`/demo`, `/book-demo`, `/contact-sales`, ...).
 */
function readDemoAddresses() {
  const source = fs.readFileSync(DEMO_PAGE_SOURCE, "utf8");
  const tableMatch =
    /pub const EXPLICIT_REDIRECTS:\s*&\[\(&str,\s*&str\)\]\s*=\s*&\[([\s\S]*?)\];/.exec(
      source,
    );

  assert.ok(
    tableMatch,
    "read no EXPLICIT_REDIRECTS from rust/crates/ou-home/src/redirects.rs",
  );

  const pairs = Array.from(
    tableMatch[1].matchAll(/\(\s*"([^"]+)",\s*"([^"]+)",?\s*\)/g),
    (match) => {
      return { from: match[1], to: match[2] };
    },
  );
  const shortPaths = pairs
    .filter((entry) => {
      return entry.to === DEMO_PAGE_PATH;
    })
    .map((entry) => {
      return entry.from;
    });

  // A list read only in part would let the tests pass vacuously.
  assert.ok(shortPaths.includes("/demo"), "EXPLICIT_REDIRECTS lost /demo");
  assert.ok(
    shortPaths.length >= 10,
    `expected at least 10 demo short paths, read ${shortPaths.length}`,
  );

  return { pagePath: DEMO_PAGE_PATH, shortPaths };
}

module.exports = {
  readDemoAddresses,
};
