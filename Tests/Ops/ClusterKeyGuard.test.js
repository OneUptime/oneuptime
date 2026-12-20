"use strict";

/**
 * Rust cluster-key safety guard across BOTH `rust/` and `ee/Rust/` (#13991).
 *
 * Ports the Rust cluster-key invariants formerly enforced by
 * `packages/Common/Tests/Server/Middleware/ClusterKeyGuard.test.ts` and
 * extends the scan to cover `ee/Rust/` whenever `ee/` is checked out:
 *
 *  - `rust/crates/ou-http-kit/` alone defines `CLUSTER_KEY_HEADER` and
 *    `encode_cluster_key_header_value`.
 *  - Every non-test `.rs` file outside `ou-http-kit/` under `rust/` and
 *    `ee/Rust/` that references `CLUSTER_KEY_HEADER`,
 *    `encode_cluster_key_header_value`, `"clusterkey"`, or `"x-clusterkey"`
 *    (with comments stripped) must be explicitly listed as:
 *      - a **checker** (verifies incoming requests; never constructs a
 *        `reqwest::Client`),
 *      - a **sender** (presents the cluster key on outbound requests; MUST
 *        disable redirects via `Policy::none()`, either directly or through
 *        `rust/crates/ou-ops/src/http.rs`), or
 *      - a **redactor** (names the header solely to scrub it from logs or
 *        closed-loop events; never constructs a `reqwest::Client`).
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const SKIPPED_DIRECTORIES = new Set([
  ".git",
  "node_modules",
  "target",
  "tests",
  "benches",
  "examples",
]);

const RUST_INSTALL_TOOLS_HTTP = "rust/crates/ou-ops/src/http.rs";
const RUST_NO_REDIRECT = "Policy::none()";
const RUST_INSTALL_TOOLS_USE = /\bcrate::http::/;
const RUST_HTTP_CLIENT = /\breqwest::Client(?:::(?:new|builder))?\b/;
const RUST_CLUSTER_KEY_NAMES =
  /\b(?:CLUSTER_KEY_HEADER|encode_cluster_key_header_value)\b|"(?:x-)?clusterkey"/i;

const RUST_CLUSTER_KEY_CHECKERS = [
  "rust/crates/ou-ingest/src/monitor_ingest.rs",
  "rust/crates/ou-security/src/auth_middleware.rs",
  "rust/crates/ou-workflow/src/api/mod.rs",
  "ee/Rust/ou-ee/src/pg_governance.rs",
];

const RUST_CLUSTER_KEY_SENDERS = [
  "rust/crates/ou-ops/src/backup_check_in.rs",
  "rust/crates/ou-ops/src/doctor/address.rs",
  "rust/crates/ou-ops/src/doctor/logs_and_bundle.rs",
  "rust/crates/ou-ops/src/doctor/mod.rs",
  "rust/crates/ou-ops/src/doctor/quickstart.rs",
  "rust/crates/ou-ops/src/doctor/schedules.rs",
  "rust/crates/ou-ops/src/in_container.rs",
  "rust/crates/ou-ops/src/in_container_diagnose.rs",
  "rust/crates/ou-ops/src/report.rs",
];

const RUST_CLUSTER_KEY_REDACTORS = [
  "rust/crates/ou-log-redaction/src/lib.rs",
  "rust/crates/ou-mcp/src/closed_loop_events.rs",
];

function relative(filePath) {
  return path.relative(REPO_ROOT, filePath).split(path.sep).join("/");
}

/**
 * Strips Rust line comments (`//...`) and nested block comments while
 * preserving string literals so doc comments mentioning `clusterkey` do not
 * trigger false positives and code inside strings is kept intact.
 */
function stripRustComments(source) {
  let out = "";
  let i = 0;
  const len = source.length;
  let blockDepth = 0;

  while (i < len) {
    const ch = source[i];
    const next = source[i + 1];

    if (blockDepth > 0) {
      if (ch === "/" && next === "*") {
        blockDepth += 1;
        i += 2;
      } else if (ch === "*" && next === "/") {
        blockDepth -= 1;
        i += 2;
      } else {
        if (ch === "\n") {
          out += "\n";
        }
        i += 1;
      }
      continue;
    }

    if (ch === "/" && next === "/") {
      i += 2;
      while (i < len && source[i] !== "\n") {
        i += 1;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      blockDepth = 1;
      i += 2;
      continue;
    }

    if (ch === '"') {
      out += ch;
      i += 1;
      while (i < len) {
        const sc = source[i];
        out += sc;
        i += 1;
        if (sc === "\\" && i < len) {
          out += source[i];
          i += 1;
        } else if (sc === '"') {
          break;
        }
      }
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

/**
 * Removes inline `#[cfg(test)] mod tests { ... }` tails from Rust source so
 * unit test code inside product files does not masquerade as production usage.
 */
function stripInlineCfgTestModule(source) {
  const match = source.match(/#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+/);
  if (!match || match.index === undefined) {
    return source;
  }
  return source.slice(0, match.index);
}

function collectRustProductFiles(rootRelative) {
  const startDir = path.join(REPO_ROOT, rootRelative);
  if (!fs.existsSync(startDir)) {
    return [];
  }

  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.isDirectory()) {
        if (SKIPPED_DIRECTORIES.has(entry.name)) {
          continue;
        }
        walk(path.join(dir, entry.name));
      } else if (
        entry.isFile() &&
        entry.name.endsWith(".rs") &&
        entry.name !== "tests.rs" &&
        entry.name !== "test.rs" &&
        !entry.name.endsWith("_tests.rs") &&
        !entry.name.endsWith("_test.rs")
      ) {
        found.push(relative(path.join(dir, entry.name)));
      }
    }
  };
  walk(startDir);
  return found.sort();
}

function rustClusterKeyRefusals(texts) {
  const refusals = [];
  const toolsFollowNoRedirect = (
    texts.get(RUST_INSTALL_TOOLS_HTTP) || ""
  ).includes(RUST_NO_REDIRECT);

  for (const [relativePath, rawText] of texts) {
    const text = stripInlineCfgTestModule(stripRustComments(rawText));
    if (!RUST_CLUSTER_KEY_NAMES.test(text)) {
      continue;
    }

    if (RUST_CLUSTER_KEY_CHECKERS.includes(relativePath)) {
      if (RUST_HTTP_CLIENT.test(text)) {
        refusals.push(
          `${relativePath} is a checker that makes requests: list it as a sender`,
        );
      }
    } else if (RUST_CLUSTER_KEY_REDACTORS.includes(relativePath)) {
      if (RUST_HTTP_CLIENT.test(text)) {
        refusals.push(
          `${relativePath} is a redactor that makes requests: list it as a sender`,
        );
      }
    } else if (RUST_CLUSTER_KEY_SENDERS.includes(relativePath)) {
      const throughTheTools =
        relativePath.startsWith("rust/crates/ou-ops/src/") &&
        RUST_INSTALL_TOOLS_USE.test(text) &&
        toolsFollowNoRedirect;

      if (!text.includes(RUST_NO_REDIRECT) && !throughTheTools) {
        refusals.push(
          `${relativePath} is a sender whose client may follow a redirect`,
        );
      }
    } else {
      refusals.push(
        `${relativePath} names the header or its encoder, and is neither a listed checker, sender nor redactor`,
      );
    }
  }

  return refusals;
}

describe("every Rust cluster-key checker, sender, and redactor across rust/ and ee/Rust/ is listed and refuses redirects", () => {
  const hasEeRust = fs.existsSync(path.join(REPO_ROOT, "ee", "Rust"));
  const files = [
    ...collectRustProductFiles("rust"),
    ...collectRustProductFiles("ee/Rust"),
  ].filter((rel) => !rel.startsWith("rust/crates/ou-http-kit/"));

  test("each Rust product file outside ou-http-kit that names the cluster key header or encoder keeps to its role", () => {
    const texts = new Map(
      files.map((rel) => [
        rel,
        fs.readFileSync(path.join(REPO_ROOT, rel), "utf8"),
      ]),
    );

    expect(rustClusterKeyRefusals(texts)).toEqual([]);

    const expectedListed = [
      ...RUST_CLUSTER_KEY_CHECKERS,
      ...RUST_CLUSTER_KEY_SENDERS,
      ...RUST_CLUSTER_KEY_REDACTORS,
    ].filter((rel) => hasEeRust || !rel.startsWith("ee/"));

    for (const listed of expectedListed) {
      const stripped = stripInlineCfgTestModule(
        stripRustComments(texts.get(listed) || ""),
      );
      expect([listed, RUST_CLUSTER_KEY_NAMES.test(stripped)]).toEqual([
        listed,
        true,
      ]);
    }
  });

  test("a Rust file that breaks the cluster-key rules fails the guard", () => {
    const naming = "use ou_http_kit::CLUSTER_KEY_HEADER;\n";
    const ownClient =
      "let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build()?;\n";
    const tools = new Map([
      [
        RUST_INSTALL_TOOLS_HTTP,
        "reqwest::Client::builder().redirect(Policy::none())",
      ],
    ]);

    // Unlisted file (including under ee/Rust/).
    expect(
      rustClusterKeyRefusals(new Map([["ee/Rust/ou-ee/src/rogue.rs", naming]])),
    ).toEqual([
      "ee/Rust/ou-ee/src/rogue.rs names the header or its encoder, and is neither a listed checker, sender nor redactor",
    ]);

    // Sender whose client follows redirects.
    const sender = RUST_CLUSTER_KEY_SENDERS[0];
    expect(
      rustClusterKeyRefusals(new Map([[sender, naming + ownClient]])),
    ).toEqual([]);
    expect(
      rustClusterKeyRefusals(
        new Map([[sender, `${naming}let client = reqwest::Client::new();\n`]]),
      ),
    ).toEqual([`${sender} is a sender whose client may follow a redirect`]);

    // Install tool sends through ou-ops/src/http.rs while it disables redirects.
    const tool = "rust/crates/ou-ops/src/report.rs";
    const throughTools = `${naming}use crate::http::{ask, Request};\n`;
    expect(
      rustClusterKeyRefusals(new Map([...tools, [tool, throughTools]])),
    ).toEqual([]);
    expect(
      rustClusterKeyRefusals(
        new Map([
          [RUST_INSTALL_TOOLS_HTTP, "reqwest::Client::builder()"],
          [tool, throughTools],
        ]),
      ),
    ).toEqual([`${tool} is a sender whose client may follow a redirect`]);

    // Checker that builds an HTTP client.
    const checker = RUST_CLUSTER_KEY_CHECKERS[0];
    expect(
      rustClusterKeyRefusals(new Map([[checker, naming + ownClient]])),
    ).toEqual([
      `${checker} is a checker that makes requests: list it as a sender`,
    ]);
  });
});
