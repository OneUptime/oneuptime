"use strict";

/**
 * The vulnerabilities in what OneUptime ships that a newer version fixes, read
 * from Grype's JSON reports (one per SBOM, as
 * Scripts/GHA/scan_sbom_vulnerabilities.sh writes them), and what to do about
 * each. Three commands:
 *
 *   gate           The Build workflow's Vulnerability gate on every pull
 *                  request into `release` (.github/workflows/build.yml) and
 *                  the release workflow's `scan-sbom-vulnerabilities` job
 *                  (.github/workflows/release.yml), so every release is gated
 *                  both on its pull request and on the multi-arch images it
 *                  actually built before anything ships. It fails while an
 *                  image the release would ship has a vulnerability that
 *                  counts (below) and that
 *                  Scripts/Security/image-vulnerability-exceptions.json does
 *                  not accept, and says what to upgrade, or that building
 *                  the images again brings the fix.
 *
 *   issues         The nightly Vulnerability Re-scan of the latest release
 *                  (.github/workflows/vulnerability-rescan.yml). Most CVEs are
 *                  published after the release that ships them, so this keeps
 *                  one GitHub issue, labelled `security`, per thing to upgrade
 *                  (a binary, an OS package, an npm package), with what the one
 *                  who picks it up needs: the images, each vulnerability and
 *                  the versions that fix it, the lines that pin it, and how to
 *                  check the fix. It rewrites an open issue while the release
 *                  still ships what it names, and closes it once a release no
 *                  longer does. Each issue gets a priority label (p0 for a
 *                  critical or known exploited vulnerability, p1 for a high
 *                  one) and, with --assignee, an owner: Vanta reads p0-p3 as
 *                  a security issue's priority, and its tests fail while an
 *                  open one has no priority or no owner. A priority or owner
 *                  someone already gave an issue is left alone.
 *
 *   release-sboms  Which of a release's assets are the SBOMs those are.
 *
 * A vulnerability counts when Grype knows a version that fixes it (fix state
 * "fixed") and it is critical or high (--fail-on), or CISA lists it as known
 * to be exploited (KEV) whatever its severity. One with no fix yet is left
 * out: nobody can act on it, and the hundreds in the Debian-based images
 * would bury the few that can be fixed. Only what people run counts: the
 * images in PRODUCT_IMAGES and, in the nightly run, the infrastructure
 * agent's binaries. The test suites' own images (TEST_IMAGES) do not.
 *
 * A browser in the browser runner counts only once a newer Playwright brings
 * a newer one. Playwright builds them itself, so nothing else does, and the
 * newest Playwright is behind Mozilla for weeks at a time: its Firefox was out
 * of date on 53 of 85 days (#22176). Until then the gate lists what it finds in
 * them, says so, and does not fail on it, and the nightly run opens no issue.
 * npm says which Playwright is the newest, and what it brings; when it does not
 * answer, the browsers count like everything else.
 *
 * Scripts/Security/image-vulnerability-exceptions.json accepts a vulnerability
 * until a date, at most 90 days ahead:
 *
 *   {
 *     "exceptions": [
 *       {
 *         "ids": ["CVE-2026-93479"],     the vulnerabilities (or an alias)
 *         "package": "nginx",            as the scanner names it, or its
 *                                        source package (openssl for libssl3)
 *         "images": ["nginx"],           optional: every image when left out
 *         "expires": "2026-11-26",       accepted through this day
 *         "reason": "Why it can wait, and what will fix it.",
 *         "issue": "https://github.com/OneUptime/oneuptime/issues/9709"
 *       }
 *     ]
 *   }
 *
 * An accepted vulnerability does not fail the gate. It still gets its issue
 * from the nightly run, unless the exception names another issue that
 * tracks it: accepted for a release is not fixed. Naming the group's own
 * issue keeps that issue open and up to date. Once an exception expires,
 * what it accepted fails the gate again.
 *
 *   node Scripts/Security/ImageVulnerabilities.js gate --reports vulnerabilities --require-product-images
 *   node Scripts/Security/ImageVulnerabilities.js issues --reports vulnerabilities \
 *     --release 16.0.0 --published-at 2026-11-19T00:34:11Z [--assignee login] [--dry-run]
 *   node Scripts/Security/ImageVulnerabilities.js release-sboms --version 16.0.0 --assets assets.txt
 *
 * Plain CommonJS with no dependencies, and `gh` and `npm` handed in, so
 * Tests/Ops/ImageVulnerabilities.test.js runs it with fakes.
 */

const childProcess = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { LOCKFILE, bundledOpenSsl } = require("./AddBundledOpenSsl");
const {
  IMAGES: RUST_CRATE_IMAGES,
  RUST_LOCKFILE,
  findCrateInLock,
} = require("./AddRustCrates");
const {
  comparePath,
  isBehind,
  findReleaseHeads,
} = require("../Release/ReleaseHistory");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DEFAULT_REPOSITORY = "OneUptime/oneuptime";
const EXCEPTIONS_FILE = "Scripts/Security/image-vulnerability-exceptions.json";
const RESCAN_WORKFLOW = ".github/workflows/vulnerability-rescan.yml";

const SEVERITIES = [
  "unknown",
  "negligible",
  "low",
  "medium",
  "high",
  "critical",
];

// The longest an exception may accept a vulnerability for, from the day it is
// checked: long enough for an upstream fix to be released, short enough that
// nothing is accepted and forgotten.
const MAX_EXCEPTION_DAYS = 90;

// A broken report or vulnerability database should not open a hundred issues.
const MAX_NEW_ISSUES = 10;

// GitHub refuses an issue body over 65,536 characters.
const MAX_TABLE_ROWS = 150;

const ISSUE_LABEL = "security";
const ISSUE_LABELS = [ISSUE_LABEL, "bug"];
const ISSUE_LABEL_COLOR = "b60205";
const ISSUE_LABEL_DESCRIPTION =
  "A vulnerability in something OneUptime ships, found by the nightly Vulnerability Re-scan";

// The label that has the Build workflow run the gate on a pull request that
// is not into `release`, such as one that upgrades what an issue names.
const GATE_LABEL = "vulnerability-gate";

// Ties an issue to the thing to upgrade it is about, across nightly runs.
const MARKER = "oneuptime-vulnerability-group";

/*
 * The priority labels Vanta reads as a security issue's priority, each with
 * the colour and description it is created with when the repository lacks
 * it. Its "Security issues assigned priorities" test fails while an open
 * `security` issue has none of them, and each "Px security issues resolved"
 * test holds the issues with that label to its deadline.
 */
const PRIORITY_LABELS = Object.freeze({
  p0: {
    color: "b60205",
    description:
      "Priority 0 (critical or known exploited). Vanta reads p0-p3 as a security issue's priority.",
  },
  p1: {
    color: "d93f0b",
    description:
      "Priority 1 (high). Vanta reads p0-p3 as a security issue's priority.",
  },
  p2: {
    color: "fbca04",
    description:
      "Priority 2 (medium). Vanta reads p0-p3 as a security issue's priority.",
  },
  p3: {
    color: "0e8a16",
    description:
      "Priority 3 (low). Vanta reads p0-p3 as a security issue's priority.",
  },
});

// A GitHub login: letters, digits and single hyphens, at most 39 characters.
const GITHUB_LOGIN_PATTERN =
  /^[A-Za-z0-9](?:[A-Za-z0-9]|-(?=[A-Za-z0-9])){0,38}$/;

/*
 * The images OneUptime ships to the people who run it, by the name
 * Scripts/GHA/generate_sboms.sh gives their SBOMs, and the file that pins
 * what is in each. Tests/Ops/ImageVulnerabilities.test.js holds every image
 * generate_sboms.sh scans to this list or TEST_IMAGES, and every one here to a
 * job of build.yml that writes its SBOM for the gate.
 */
const PRODUCT_IMAGES = Object.freeze({
  app: "rust/Dockerfile.app",
  "app-enterprise": "rust/Dockerfile.app",
  nginx: "packages/Nginx/Dockerfile.tpl",
  probe: "rust/Dockerfile.probe",
  "browser-runner": "packages/BrowserRunner/Dockerfile.tpl",
  runner: "rust/Dockerfile.runner",
  "sip-voice-gateway": "rust/Dockerfile.sip-voice-gateway",
  "docker-agent": "agents/DockerAgent/Dockerfile.tpl",
  "podman-agent": "agents/PodmanAgent/Dockerfile.tpl",
  agent: "rust/Dockerfile.oneuptime-agent",
  "resource-ai-agent": "rust/Dockerfile.resource-ai-agent",
  // What `helm test` runs, in the cluster OneUptime is installed in.
  test: "Tests/Dockerfile.tpl",
});

// Shipped as binaries rather than an image: each release attaches an SBOM of
// the binary for every platform it builds.
const INFRASTRUCTURE_AGENT = "infrastructure-agent";

const SOURCES = Object.freeze({
  ...PRODUCT_IMAGES,
  [INFRASTRUCTURE_AGENT]: "rust/bins/oneuptime-agent/Cargo.toml",
});

/*
 * Images a release publishes that nobody runs in production: the end-to-end
 * suites' image, and the server the end-to-end tests monitor. Their findings
 * neither fail the gate nor open issues.
 */
const TEST_IMAGES = Object.freeze(["e2e", "test-server"]);

// What `docker build` builds for each image, in the gate's instructions.
const BUILD_TARGETS = Object.freeze({
  app: "community",
  "app-enterprise": "enterprise",
});

const ID_PATTERN = /^[A-Za-z][A-Za-z0-9._:-]{2,80}$/;
const OS_PACKAGE_TYPES = ["apk", "deb", "rpm"];
const BUNDLED_OPENSSL = "bundled:openssl";

// The browsers that Playwright puts into the browser runner's image, all of
// them one thing to upgrade: Playwright.
const PLAYWRIGHT_BROWSERS = "bundled:playwright";
const PLAYWRIGHT_BROWSERS_IMAGE = "browser-runner";
const PLAYWRIGHT_BROWSERS_PATH = "/ms-playwright-browsers/";
const PLAYWRIGHT_PACKAGE = "packages/BrowserRunner";

const INSTALL_COMMAND =
  /\b(apk add|apt-get install|apt install|dnf install|yum install|microdnf install)\b/;

// ─── Small helpers ─────────────────────────────────────────────────────────

function rank(severity) {
  return Math.max(0, SEVERITIES.indexOf(String(severity || "").toLowerCase()));
}

function severityName(severity) {
  const name = SEVERITIES[rank(severity)];
  return name.charAt(0).toUpperCase() + name.slice(1);
}

function unique(values) {
  return [...new Set(values)];
}

function compareText(left, right) {
  if (left < right) {
    return -1;
  }
  return left > right ? 1 : 0;
}

function imageOrder(image) {
  const order = Object.keys(SOURCES).indexOf(image);
  return order < 0 ? Number.MAX_SAFE_INTEGER : order;
}

function compareImages(left, right) {
  return imageOrder(left) - imageOrder(right) || compareText(left, right);
}

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function escapeRegExp(text) {
  return String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function isScannedImage(image) {
  return hasOwn(SOURCES, image);
}

/*
 * "a", "a and b", "a, b and c".
 */
function listOf(items) {
  if (items.length <= 1) {
    return items.join("");
  }
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

function plural(count, one, many) {
  return `${count} ${count === 1 ? one : many}`;
}

function addDays(day, days) {
  const date = new Date(`${day}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

function isDay(value) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) {
    return false;
  }
  const date = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === value
  );
}

function todayUtc() {
  return new Date().toISOString().slice(0, 10);
}

/*
 * Text from an SBOM or a scanner report, as an inline code span: what is in
 * one is never read as Markdown, a link or a mention (`@babel/core`). A pipe
 * is escaped for the tables it sits in (tablePipes).
 */
function code(value) {
  const text = tablePipes(
    String(value === undefined || value === null ? "" : value)
      .replace(/[\r\n`]+/g, " ")
      .trim()
      .slice(0, 200),
  );
  return text ? `\`${text}\`` : "";
}

/*
 * A text whose every "|" stays in the table cell it is placed in, as Common's
 * markdownTableCell keeps one (packages/Common/Utils/Markdown/
 * MarkdownTableCell.ts, which the scripts cannot import). A table reader ends
 * the cell at a "|" after an even number of backslashes, none included, so a
 * backslash the text holds decides what an escape before a "|" means: "C:\|"
 * escaped once more is "C:\\|", which ends the cell. So a "|" gets a
 * backslash only where an even number of them comes before it. A walk, as a
 * replace of each "|" alone is the escape code scanning reports for leaving
 * the backslashes out (js/incomplete-sanitization).
 */
function tablePipes(text) {
  let written = "";
  // Where the text not yet written starts.
  let pending = 0;
  // How many backslashes come right before the current character.
  let backslashes = 0;
  for (let index = 0; index < text.length; index++) {
    const character = text.charAt(index);
    if (character === "\\") {
      backslashes++;
      continue;
    }
    if (character === "|" && backslashes % 2 === 0) {
      written += `${text.slice(pending, index)}\\|`;
      pending = index + 1;
    }
    backslashes = 0;
  }
  return written + text.slice(pending);
}

/*
 * The advisory page of a vulnerability ID, for the IDs whose form says where
 * it is. Anything else is shown as code, unlinked.
 */
function advisoryUrl(id) {
  if (/^CVE-\d{4}-\d{4,}$/.test(id)) {
    return `https://nvd.nist.gov/vuln/detail/${id}`;
  }
  if (/^GHSA(-[23456789cfghjmpqrvwx]{4}){3}$/.test(id)) {
    return `https://github.com/advisories/${id}`;
  }
  if (/^GO-\d{4}-\d{4,}$/.test(id)) {
    return `https://pkg.go.dev/vuln/${id}`;
  }
  if (/^RUSTSEC-\d{4}-\d{4,}$/.test(id)) {
    return `https://rustsec.org/advisories/${id}`;
  }
  return null;
}

function vulnerabilityLink(id) {
  const url = advisoryUrl(id);
  return url ? `[${id}](${url})` : code(id);
}

// ─── Reports ───────────────────────────────────────────────────────────────

const AGENT_BINARY_SBOM =
  /^oneuptime-infrastructure-agent_([a-z0-9]+)_([a-z0-9]+)\.cdx\.json$/;
const AGENT_ARCHIVE_SBOM =
  /^oneuptime-infrastructure-agent_([a-z0-9]+)_([a-z0-9]+)\.(?:tar\.gz|zip)\.cdx\.json$/;
const AGENT_REPORT_BASE =
  /^oneuptime-infrastructure-agent_([a-z0-9]+)_([a-z0-9]+)(?:\.(?:tar\.gz|zip))?$/;

/*
 * The image (or the infrastructure agent) and platform a report or SBOM is
 * of, from its file name: <image>-<version>-linux-<arch> for a release's
 * images, oneuptime-infrastructure-agent_<os>_<arch> (or
 * oneuptime-infrastructure-agent_<os>_<arch>.tar.gz / .zip for the Rust agent
 * archives) for the agent, and <image> for the SBOMs the gate's build jobs
 * write.
 */
function reportTarget(fileName) {
  const base = path.basename(fileName).replace(/\.(grype|cdx)\.json$/, "");
  const release = /^(.+)-\d+\.\d+\.\d+-linux-(amd64|arm64)$/.exec(base);
  if (release) {
    return { image: release[1], platform: `linux/${release[2]}` };
  }
  const agent = AGENT_REPORT_BASE.exec(base);
  if (agent) {
    return { image: INFRASTRUCTURE_AGENT, platform: `${agent[1]}/${agent[2]}` };
  }
  return { image: base, platform: "" };
}

/*
 * The SBOMs of a release that the nightly run scans: every product image's,
 * for both architectures, and one infrastructure agent SBOM per platform.
 * Older GoReleaser releases attached bare `<name>_<os>_<arch>.cdx.json` files
 * beside archive SBOMs; Rust releases (PackageRustAgentRelease.sh) attach
 * `<name>_<os>_<arch>.(tar.gz|zip).cdx.json`. When both exist for the same
 * platform, the bare SBOM wins so a platform is never scanned twice. Test
 * images and MSI SBOMs (which duplicate the Windows archives) are skipped.
 */
function releaseSboms(assetNames, version) {
  const imageSbom = new RegExp(
    `^(.+)-${escapeRegExp(version)}-linux-(amd64|arm64)\\.cdx\\.json$`,
  );
  const selected = [];
  const coveredAgentPlatforms = new Set();
  const archiveAgentSboms = [];

  for (const name of unique(assetNames).sort(compareText)) {
    const image = imageSbom.exec(name);
    if (image) {
      if (hasOwn(PRODUCT_IMAGES, image[1])) {
        selected.push(name);
      }
      continue;
    }
    const binaryAgent = AGENT_BINARY_SBOM.exec(name);
    if (binaryAgent) {
      coveredAgentPlatforms.add(`${binaryAgent[1]}/${binaryAgent[2]}`);
      selected.push(name);
      continue;
    }
    const archiveAgent = AGENT_ARCHIVE_SBOM.exec(name);
    if (archiveAgent) {
      archiveAgentSboms.push({
        name,
        platform: `${archiveAgent[1]}/${archiveAgent[2]}`,
      });
    }
  }

  for (const candidate of archiveAgentSboms) {
    if (coveredAgentPlatforms.has(candidate.platform)) {
      continue;
    }
    coveredAgentPlatforms.add(candidate.platform);
    selected.push(candidate.name);
  }

  return selected.sort(compareText);
}

/*
 * Every *.grype.json in a directory, with what it is a report of.
 */
function readReports(directory) {
  return fs
    .readdirSync(directory)
    .filter((name) => {
      return name.endsWith(".grype.json");
    })
    .sort(compareText)
    .map((name) => {
      return {
        file: name,
        ...reportTarget(name),
        report: JSON.parse(fs.readFileSync(path.join(directory, name), "utf8")),
      };
    });
}

/*
 * One finding per match in a Grype report (grype -o json).
 */
function findingsOf(report, target) {
  return ((report && report.matches) || []).map((match) => {
    const vulnerability = match.vulnerability || {};
    const artifact = match.artifact || {};
    const fix = vulnerability.fix || {};
    const fixVersions = (fix.versions || []).map(String).filter(Boolean);
    const id = String(vulnerability.id || "");
    // The day CISA added each entry, when it is one: it is shown as written.
    const exploited = (vulnerability.knownExploited || [])
      .map((entry) => {
        const added = String((entry && entry.dateAdded) || "");
        return /^\d{4}-\d{2}-\d{2}$/.test(added) ? added : "";
      })
      .sort(compareText);

    return {
      image: target.image,
      platforms: target.platform ? [target.platform] : [],
      id,
      aliases: unique(
        (match.relatedVulnerabilities || [])
          .map((related) => {
            return String((related && related.id) || "");
          })
          .filter((alias) => {
            return alias && alias !== id;
          }),
      ),
      severity: SEVERITIES[rank(vulnerability.severity)],
      // The day CISA added it to its catalogue, "" when that is not given,
      // and null when it is not there at all.
      knownExploited: exploited.length > 0 ? exploited[0] : null,
      fixed: fix.state === "fixed" && fixVersions.length > 0,
      fixVersions,
      package: String(artifact.name || ""),
      version: String(artifact.version || ""),
      type: String(artifact.type || ""),
      upstream: String(((artifact.upstreams || [])[0] || {}).name || ""),
      location: String(((artifact.locations || [])[0] || {}).path || ""),
    };
  });
}

/*
 * Whether a finding is one to act on: it has a fix, and it is at least as
 * severe as failOn or known to be exploited.
 */
function counts(finding, failOn) {
  return (
    finding.fixed &&
    (rank(finding.severity) >= rank(failOn) || finding.knownExploited !== null)
  );
}

/*
 * The findings to act on in the scanned images, once each: a finding both
 * architectures share is one finding on both platforms.
 */
function actionableFindings(reports, failOn = "high") {
  const merged = new Map();

  for (const entry of reports) {
    if (!isScannedImage(entry.image)) {
      continue;
    }
    for (const finding of findingsOf(entry.report, entry)) {
      if (!counts(finding, failOn)) {
        continue;
      }
      const key = [
        finding.image,
        finding.id,
        finding.package,
        finding.version,
        finding.location,
      ].join("\u0000");
      const existing = merged.get(key);
      if (existing) {
        existing.platforms = unique([
          ...existing.platforms,
          ...finding.platforms,
        ]).sort(compareText);
      } else {
        merged.set(key, finding);
      }
    }
  }

  return [...merged.values()];
}

/*
 * The browser that a finding is in, by its folder among Playwright's:
 * firefox-1589. Empty for a finding anywhere else.
 */
function playwrightBrowserOf(finding) {
  return finding.image === PLAYWRIGHT_BROWSERS_IMAGE &&
    finding.location.startsWith(PLAYWRIGHT_BROWSERS_PATH)
    ? finding.location.slice(PLAYWRIGHT_BROWSERS_PATH.length).split("/")[0]
    : "";
}

/*
 * The browsers that a version of Playwright installs, by their folders.
 */
function browsersOf(version, npm) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "playwright-"));
  try {
    npm([
      "pack",
      "--loglevel=error",
      `playwright-core@${version}`,
      "--pack-destination",
      folder,
    ]);
    const listed = childProcess.execFileSync("tar", [
      "-xzOf",
      path.join(folder, `playwright-core-${version}.tgz`),
      "package/browsers.json",
    ]);
    return JSON.parse(listed).browsers.map(({ name, revision }) => {
      return `${name.replace(/-/g, "_")}-${revision}`;
    });
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
}

/*
 * The Playwright that this checkout builds the browser runner with, the newest
 * there is, and the browsers that one brings, or null when this checkout has
 * it. It can bring the same as an older one: three of the five patch releases
 * from 1.62 to 1.66 did. When npm does not say, `newest` is null, and no
 * browser is known to be the newest.
 */
function playwrightVersions(npm, { root = REPO_ROOT } = {}) {
  const lock = JSON.parse(
    fs.readFileSync(
      path.join(root, PLAYWRIGHT_PACKAGE, "package-lock.json"),
      "utf8",
    ),
  );
  const installed = lock.packages["node_modules/playwright"].version;
  try {
    const newest = npm(["view", "playwright@latest", "version"]).trim();
    if (/^\d+\.\d+\.\d+$/.test(newest)) {
      const isNewer =
        newest.localeCompare(installed, "en", { numeric: true }) > 0;
      const browsers = isNewer ? browsersOf(newest, npm) : null;
      return { installed, newest, browsers };
    }
  } catch {
    // It counts as no answer.
  }
  return { installed, newest: null, browsers: [] };
}

/*
 * Findings in two: those in a browser that waits for a newer Playwright, since
 * the newest there is brings no other, and those that count now. `playwright`
 * is asked only when something was found in its browsers.
 */
function waitForPlaywright(findings, playwright) {
  if (!findings.some(playwrightBrowserOf)) {
    return { waiting: [], counted: findings, playwright: null };
  }
  const versions = playwright();
  const waits = (finding) => {
    const browser = playwrightBrowserOf(finding);
    return (
      browser !== "" &&
      (versions.browsers === null || versions.browsers.includes(browser))
    );
  };
  return {
    waiting: findings.filter(waits),
    counted: findings.filter((finding) => {
      return !waits(finding);
    }),
    playwright: versions,
  };
}

/*
 * What is wrong with the images a set of reports is of: product images the
 * gate has no report for, and images it does not know, which belong in
 * PRODUCT_IMAGES or TEST_IMAGES.
 */
function coverageProblems(reports, { requireProductImages = false } = {}) {
  const images = unique(
    reports.map((entry) => {
      return entry.image;
    }),
  );
  const problems = [];

  if (requireProductImages) {
    const missing = Object.keys(PRODUCT_IMAGES).filter((image) => {
      return !images.includes(image);
    });
    if (missing.length > 0) {
      problems.push(
        `No report for ${listOf(missing)}: no SBOM was produced for ${missing.length === 1 ? "it" : "them"}.`,
      );
    }
  }

  const unknown = images.filter((image) => {
    return !isScannedImage(image) && !TEST_IMAGES.includes(image);
  });
  if (unknown.length > 0) {
    problems.push(
      `Reports for images this script does not know: ${listOf(unknown)}. Add each to PRODUCT_IMAGES or TEST_IMAGES in Scripts/Security/ImageVulnerabilities.js.`,
    );
  }

  return problems;
}

// ─── Exceptions ────────────────────────────────────────────────────────────

const EXCEPTION_KEYS = [
  "ids",
  "package",
  "images",
  "expires",
  "reason",
  "issue",
];

/*
 * The exceptions file's entries, checked: what is wrong with any of them is
 * an error, which fails the gate.
 */
function readExceptions(
  raw,
  { today, repository = DEFAULT_REPOSITORY, source = EXCEPTIONS_FILE },
) {
  const exceptions = [];
  const errors = [];

  if (
    !raw ||
    typeof raw !== "object" ||
    Array.isArray(raw) ||
    !Array.isArray(raw.exceptions)
  ) {
    return {
      exceptions,
      errors: [`${source} must be an object with an "exceptions" list.`],
    };
  }

  const latest = addDays(today, MAX_EXCEPTION_DAYS);
  const issuePattern = new RegExp(
    `^https://github\\.com/${escapeRegExp(repository)}/issues/\\d+$`,
  );

  raw.exceptions.forEach((entry, index) => {
    const label = `${source} exceptions[${index}]`;

    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`${label} must be an object.`);
      return;
    }

    const problems = [];
    const unknown = Object.keys(entry).filter((key) => {
      return !EXCEPTION_KEYS.includes(key);
    });
    if (unknown.length > 0) {
      problems.push(
        `has keys it does not take (${unknown.join(", ")}); it takes ${EXCEPTION_KEYS.join(", ")}`,
      );
    }
    if (
      !Array.isArray(entry.ids) ||
      entry.ids.length === 0 ||
      !entry.ids.every((id) => {
        return typeof id === "string" && ID_PATTERN.test(id);
      })
    ) {
      problems.push(
        `needs "ids", a list of vulnerability IDs (CVE-..., GHSA-...)`,
      );
    }
    if (typeof entry.package !== "string" || !entry.package.trim()) {
      problems.push(
        `needs "package", the package as the scanner names it or its source package`,
      );
    }
    if (
      entry.images !== undefined &&
      (!Array.isArray(entry.images) ||
        entry.images.length === 0 ||
        !entry.images.every((image) => {
          return hasOwn(SOURCES, image);
        }))
    ) {
      problems.push(
        `has "images" that are not a list of ${Object.keys(SOURCES).join(", ")}`,
      );
    }
    if (typeof entry.expires !== "string" || !isDay(entry.expires)) {
      problems.push(`needs "expires", a YYYY-MM-DD date`);
    } else if (entry.expires > latest) {
      problems.push(
        `expires on ${entry.expires}, more than ${MAX_EXCEPTION_DAYS} days away (${latest} at the latest)`,
      );
    }
    if (typeof entry.reason !== "string" || !entry.reason.trim()) {
      problems.push(`needs "reason", why it can wait and what will fix it`);
    }
    if (
      entry.issue !== undefined &&
      (typeof entry.issue !== "string" || !issuePattern.test(entry.issue))
    ) {
      problems.push(
        `has an "issue" that is not https://github.com/${repository}/issues/<number>`,
      );
    }

    if (problems.length > 0) {
      errors.push(`${label} ${problems.join("; ")}.`);
      return;
    }

    exceptions.push({
      index,
      ids: unique(entry.ids),
      package: entry.package.trim(),
      images: entry.images ? unique(entry.images) : null,
      expires: entry.expires,
      reason: entry.reason.trim(),
      issue: entry.issue || null,
    });
  });

  return { exceptions, errors };
}

function idsOf(finding) {
  return [finding.id, ...finding.aliases];
}

function covers(exception, finding) {
  const ids = idsOf(finding);
  return (
    exception.ids.some((id) => {
      return ids.includes(id);
    }) &&
    (exception.package === finding.package ||
      (finding.upstream !== "" && exception.package === finding.upstream)) &&
    (exception.images === null || exception.images.includes(finding.image))
  );
}

/*
 * The findings an exception does not accept today (failing: an expired one
 * does not accept), the ones one does (accepted), the exceptions that have
 * expired, and the IDs of each exception that match nothing (stale), so the
 * file can be pruned.
 */
function classify(findings, exceptions, today) {
  const failing = [];
  const accepted = [];
  const matched = new Map(
    exceptions.map((exception) => {
      return [exception, new Set()];
    }),
  );

  for (const finding of findings) {
    const covering = exceptions.filter((exception) => {
      return covers(exception, finding);
    });
    for (const exception of covering) {
      for (const id of exception.ids) {
        if (idsOf(finding).includes(id)) {
          matched.get(exception).add(id);
        }
      }
    }
    const active = covering.find((exception) => {
      return exception.expires >= today;
    });
    if (active) {
      accepted.push({ ...finding, exception: active });
    } else {
      failing.push({
        ...finding,
        expiredException:
          covering.find((exception) => {
            return exception.expires < today;
          }) || null,
      });
    }
  }

  return {
    failing,
    accepted,
    expired: exceptions.filter((exception) => {
      return exception.expires < today;
    }),
    stale: exceptions
      .map((exception) => {
        return {
          exception,
          ids: exception.ids.filter((id) => {
            return !matched.get(exception).has(id);
          }),
        };
      })
      .filter((entry) => {
        return entry.ids.length > 0;
      }),
  };
}

// ─── Groups: one per thing to upgrade ──────────────────────────────────────

/*
 * What a finding is fixed by upgrading: the infrastructure agent's go.mod
 * (its binary is /oneuptime-infrastructure-agent, and .exe on Windows: one
 * upgrade either way), Playwright (every browser it brings), the binary that
 * holds a Go module (all of /otelcol-contrib's modules are fixed by one newer
 * collector), the source package of an OS package (libssl3 and libcrypto3 by
 * one openssl), the OpenSSL compiled into OneUptime's own programs, for which
 * Grype has no type of package, or the package itself.
 */
function groupKey(finding) {
  if (finding.image === INFRASTRUCTURE_AGENT) {
    return `agent:${INFRASTRUCTURE_AGENT}`;
  }
  if (playwrightBrowserOf(finding)) {
    return PLAYWRIGHT_BROWSERS;
  }
  if (
    (finding.type === "go-module" || finding.type === "binary") &&
    finding.location
  ) {
    return `binary:${finding.location}`;
  }
  if (OS_PACKAGE_TYPES.includes(finding.type)) {
    return `${finding.type}:${finding.upstream || finding.package}`;
  }
  if (finding.type === "UnknownPackage" && finding.package === "openssl") {
    return BUNDLED_OPENSSL;
  }
  return `${finding.type || "package"}:${finding.package}`;
}

function splitKey(key) {
  const separator = key.indexOf(":");
  return { kind: key.slice(0, separator), value: key.slice(separator + 1) };
}

function groupName(key) {
  const { kind, value } = splitKey(key);
  return kind === "binary" ? path.posix.basename(value) || value : value;
}

/*
 * A group's findings as rows, one per vulnerability and installed version,
 * with every image it is in; and its counts by severity, each vulnerability
 * counted once.
 */
function describeGroup(key, findings) {
  const { kind, value } = splitKey(key);
  const rows = new Map();
  const platforms = {};

  for (const finding of findings) {
    platforms[finding.image] = unique([
      ...(platforms[finding.image] || []),
      ...finding.platforms,
    ]).sort(compareText);

    const rowKey = [finding.id, finding.package, finding.version].join(
      "\u0000",
    );
    if (!rows.has(rowKey)) {
      rows.set(rowKey, {
        id: finding.id,
        severity: finding.severity,
        knownExploited: finding.knownExploited,
        package: finding.package,
        version: finding.version,
        fixVersions: [],
        images: [],
      });
    }
    const row = rows.get(rowKey);
    row.images = unique([...row.images, finding.image]).sort(compareImages);
    row.fixVersions = unique([...row.fixVersions, ...finding.fixVersions]);
    if (rank(finding.severity) > rank(row.severity)) {
      row.severity = finding.severity;
    }
    if (row.knownExploited === null) {
      row.knownExploited = finding.knownExploited;
    }
  }

  const sorted = [...rows.values()].sort((left, right) => {
    return (
      Number(right.knownExploited !== null) -
        Number(left.knownExploited !== null) ||
      rank(right.severity) - rank(left.severity) ||
      compareText(left.id, right.id) ||
      compareText(left.package, right.package)
    );
  });

  const severityById = new Map();
  for (const row of sorted) {
    if (
      !severityById.has(row.id) ||
      rank(row.severity) > rank(severityById.get(row.id))
    ) {
      severityById.set(row.id, row.severity);
    }
  }
  const severityCounts = {};
  for (const severity of severityById.values()) {
    severityCounts[severity] = (severityCounts[severity] || 0) + 1;
  }

  return {
    key,
    kind,
    location: kind === "binary" ? value : "",
    name: groupName(key),
    images: Object.keys(platforms).sort(compareImages),
    platforms,
    rows: sorted,
    findings,
    severityCounts,
    vulnerabilities: severityById.size,
    knownExploited: unique(
      sorted
        .filter((row) => {
          return row.knownExploited !== null;
        })
        .map((row) => {
          return row.id;
        }),
    ),
  };
}

function groupsOf(findings) {
  const byKey = new Map();
  for (const finding of findings) {
    const key = groupKey(finding);
    if (!byKey.has(key)) {
      byKey.set(key, []);
    }
    byKey.get(key).push(finding);
  }

  return [...byKey.entries()]
    .map(([key, groupFindings]) => {
      return describeGroup(key, groupFindings);
    })
    .sort((left, right) => {
      return (
        right.knownExploited.length - left.knownExploited.length ||
        (right.severityCounts.critical || 0) -
          (left.severityCounts.critical || 0) ||
        (right.severityCounts.high || 0) - (left.severityCounts.high || 0) ||
        right.vulnerabilities - left.vulnerabilities ||
        compareText(left.key, right.key)
      );
    });
}

/*
 * "3 critical and 1 high", worst first.
 */
function severityPhrase(severityCounts) {
  return listOf(
    [...SEVERITIES]
      .reverse()
      .filter((severity) => {
        return (severityCounts[severity] || 0) > 0;
      })
      .map((severity) => {
        return `${severityCounts[severity]} ${severity}`;
      }),
  );
}

function isRustAgent(group) {
  return (
    group.kind === "agent" &&
    group.findings.some((finding) => {
      return finding.type === "rust-crate";
    })
  );
}

/*
 * An issue's title is plain text, so a name from an SBOM is cut to the
 * characters a package or binary name is made of: nothing in it can mention
 * anyone (@babel/core reads babel/core).
 */
function groupTitle(group) {
  if (group.kind === "agent") {
    return isRustAgent(group)
      ? "Security: upgrade the infrastructure agent's Rust dependencies"
      : "Security: upgrade the infrastructure agent's Go dependencies";
  }
  if (group.key === BUNDLED_OPENSSL) {
    return "Security: upgrade the OpenSSL compiled into OneUptime's own programs";
  }
  if (group.key === PLAYWRIGHT_BROWSERS) {
    return `Security: upgrade Playwright, for the browsers in the ${PLAYWRIGHT_BROWSERS_IMAGE} image`;
  }
  const name = group.name.replace(/[^A-Za-z0-9._/:+~-]/g, "").slice(0, 80);
  return `Security: upgrade ${name || "a package"} in the ${listOf(group.images)} image${group.images.length === 1 ? "" : "s"}`;
}

function groupHeading(group) {
  if (group.kind === "agent") {
    return isRustAgent(group)
      ? `the infrastructure agent's Rust dependencies (${code(SOURCES[INFRASTRUCTURE_AGENT])})`
      : `the infrastructure agent's Go dependencies (${code(SOURCES[INFRASTRUCTURE_AGENT])})`;
  }
  if (group.key === BUNDLED_OPENSSL) {
    return `the OpenSSL compiled into OneUptime's own programs, in ${listOf(group.images)}`;
  }
  if (group.key === PLAYWRIGHT_BROWSERS) {
    return `the browsers that Playwright brings, in ${PLAYWRIGHT_BROWSERS_IMAGE}`;
  }
  const what =
    group.kind === "binary"
      ? `${code(group.name)} (${code(group.location)})`
      : `${code(group.name)} (${group.kind})`;
  return `${what} in ${listOf(group.images)}`;
}

// ─── Where it comes from ───────────────────────────────────────────────────

/*
 * A version as it is written where it is pinned: 1.30.5 for the apk package
 * 1.30.5-r1, 1.26.8 for go1.26.8, 0.58.0 for v0.58.0. Null when it holds no
 * number with three parts: a shorter one (3.24) is in too many lines that
 * have nothing to do with it (alpine3.24).
 */
function versionCore(version) {
  const match = /\d+\.\d+\.\d+(?:\.\d+)*/.exec(String(version || ""));
  return match ? match[0] : null;
}

/*
 * Whether a line names a binary: as a word or a path's last part, not as a
 * directory (/etc/otelcol-contrib/config.yaml is the collector's config, not
 * the collector).
 */
function namesBinary(lower, name) {
  return new RegExp(`(^|[^a-z0-9.-])${escapeRegExp(name)}(?![a-z0-9./-])`).test(
    lower,
  );
}

/*
 * The lines of a Dockerfile (or go.mod) that likely pin what a group is
 * about, most telling first: one with an installed version in it, one that
 * names the binary together with a version, an install command that names
 * the package, Go's go and toolchain lines for its standard library, then
 * any other that names the binary. The base images (FROM, not a stage of the
 * same file) are listed as well, since what a base image carries is pinned
 * by its FROM line alone.
 */
function hintLines(text, group) {
  const versions = new Set();
  const modules = new Set();
  const packages = new Set();
  const binary = group.kind === "binary" ? group.name.toLowerCase() : null;
  let standardLibrary = false;

  for (const finding of group.findings) {
    const core = versionCore(finding.version);
    if (core) {
      versions.add(core);
    }
    if (finding.type === "go-module" && finding.package === "stdlib") {
      standardLibrary = true;
    } else if (finding.type === "go-module") {
      modules.add(finding.package.toLowerCase());
    } else {
      packages.add(finding.package.toLowerCase());
      if (finding.upstream) {
        packages.add(finding.upstream.toLowerCase());
      }
    }
  }

  const named = [];
  const bases = [];
  const stages = new Set();

  text.split(/\r?\n/).forEach((raw, index) => {
    const line = raw.trim();
    if (
      !line ||
      line.startsWith("#") ||
      line.startsWith("//") ||
      /^LABEL\s/i.test(line)
    ) {
      return;
    }
    const lower = line.toLowerCase();
    const words = lower.split(/[\s=\\]+/);
    const from = /^from\s+(?:--\S+\s+)*(\S+)(?:\s+as\s+(\S+))?/.exec(lower);
    const ofStage = from !== null && stages.has(from[1]);
    if (from && from[2]) {
      stages.add(from[2]);
    }

    let score = 0;
    if (
      [...versions].some((version) => {
        return lower.includes(version);
      })
    ) {
      score += 4;
    }
    if (binary && namesBinary(lower, binary)) {
      score += /version|\d+\.\d+/.test(lower) ? 3 : 1;
    }
    if (
      [...modules].some((module) => {
        return words.includes(module);
      })
    ) {
      score += 3;
    }
    if (
      INSTALL_COMMAND.test(lower) &&
      [...packages].some((name) => {
        return words.includes(name);
      })
    ) {
      score += 3;
    }
    if (standardLibrary && /^(go|toolchain)\s/.test(line)) {
      score += 3;
    }

    const entry = { line: index + 1, text: line.slice(0, 160), score };
    if (score > 0) {
      named.push(entry);
    } else if (from && !ofStage) {
      bases.push(entry);
    }
  });

  const strongest = [...named]
    .sort((left, right) => {
      return right.score - left.score || left.line - right.line;
    })
    .slice(0, 6)
    .sort((left, right) => {
      return left.line - right.line;
    });
  const strip = ({ line, text: lineText }) => {
    return { line, text: lineText };
  };

  return { named: strongest.map(strip), bases: bases.slice(0, 4).map(strip) };
}

function rustLockHints(group, root) {
  const lockfiles = isRustAgent(group)
    ? [RUST_LOCKFILE]
    : unique(
        group.images
          .map((image) => {
            return (
              RUST_CRATE_IMAGES[image] && RUST_CRATE_IMAGES[image].lockfile
            );
          })
          .filter(Boolean),
      );
  const files = lockfiles.length > 0 ? lockfiles : [RUST_LOCKFILE];
  const versionsByCrate = new Map();

  for (const finding of group.findings) {
    if (finding.type !== "rust-crate" || !finding.package) {
      continue;
    }
    if (!versionsByCrate.has(finding.package)) {
      versionsByCrate.set(finding.package, []);
    }
    if (finding.version) {
      versionsByCrate.get(finding.package).push(finding.version);
    }
  }

  return files.map((file) => {
    let lock;
    try {
      lock = fs.readFileSync(path.join(root, file), "utf8");
    } catch {
      return { file, named: [], bases: [], missing: true };
    }
    const seen = new Set();
    const named = [];
    for (const [crateName, versions] of versionsByCrate.entries()) {
      for (const hit of findCrateInLock(lock, crateName, unique(versions))) {
        if (seen.has(hit.line)) {
          continue;
        }
        seen.add(hit.line);
        named.push({ line: hit.line, text: hit.text });
      }
    }
    named.sort((left, right) => {
      return left.line - right.line;
    });
    return { file, named: named.slice(0, 6), bases: [], missing: false };
  });
}

function sourceHints(group, { root = REPO_ROOT } = {}) {
  if (group.key === BUNDLED_OPENSSL) {
    const lock = fs.readFileSync(path.join(root, LOCKFILE), "utf8");
    const { line } = bundledOpenSsl(lock);
    const text = `openssl-src, ${lock.split(/\r?\n/)[line - 1]}`;
    return [{ file: LOCKFILE, named: [{ line, text }], bases: [] }];
  }
  if (group.key === PLAYWRIGHT_BROWSERS) {
    const file = `${PLAYWRIGHT_PACKAGE}/package.json`;
    const lines = fs.readFileSync(path.join(root, file), "utf8").split("\n");
    const line = lines.findIndex((text) => {
      return text.includes('"playwright": ');
    });
    const text = lines[line].trim();
    return [{ file, named: [{ line: line + 1, text }], bases: [] }];
  }
  if (group.kind === "rust-crate" || isRustAgent(group)) {
    return rustLockHints(group, root);
  }
  return unique(
    group.images
      .map((image) => {
        return SOURCES[image];
      })
      .filter(Boolean),
  ).map((file) => {
    let text;
    try {
      text = fs.readFileSync(path.join(root, file), "utf8");
    } catch {
      return { file, named: [], bases: [], missing: true };
    }
    return { file, ...hintLines(text, group), missing: false };
  });
}

/*
 * Whether building the images again brings a group's fix: an OS package whose
 * version none of the lines pins. Every image takes its distribution's newest
 * packages when it is built (Tests/Ops/NewestPackagesInImages.test.js), so a
 * fix that Debian published since then needs no change of ours (#22177).
 */
function comesWithABuild(group, hints) {
  const versions = group.findings
    .map(({ version }) => {
      return versionCore(version);
    })
    .filter(Boolean);
  return (
    OS_PACKAGE_TYPES.includes(group.kind) &&
    !hints.some(({ named }) => {
      return named.some(({ text }) => {
        return versions.some((version) => {
          return text.includes(version);
        });
      });
    })
  );
}

function lineLink(file, line, { repository, ref }) {
  return `[${file}:${line}](https://github.com/${repository}/blob/${ref}/${file}#L${line})`;
}

function renderHints(hints, options) {
  const lines = [];
  for (const hint of hints) {
    if (hint.missing) {
      lines.push(`- ${code(hint.file)}: not found on ${options.ref}.`);
      continue;
    }
    for (const entry of hint.named) {
      lines.push(
        `- ${lineLink(hint.file, entry.line, options)}: ${code(entry.text)}`,
      );
    }
    for (const entry of hint.bases) {
      lines.push(
        `- ${lineLink(hint.file, entry.line, options)} (base image): ${code(entry.text)}`,
      );
    }
    if (hint.named.length === 0 && hint.bases.length === 0) {
      lines.push(`- ${code(hint.file)}: no line names it.`);
    }
  }
  return lines;
}

// ─── Rendering ─────────────────────────────────────────────────────────────

function severityCell(row) {
  if (row.knownExploited === null) {
    return severityName(row.severity);
  }
  return `${severityName(row.severity)}, known exploited${row.knownExploited ? ` (CISA, ${row.knownExploited})` : " (CISA)"}`;
}

function vulnerabilityTable(group) {
  const shown = group.rows.slice(0, MAX_TABLE_ROWS);
  const lines = [
    "| Vulnerability | Severity | Package | Installed | Fixed in | Images |",
    "| --- | --- | --- | --- | --- | --- |",
    ...shown.map((row) => {
      return `| ${vulnerabilityLink(row.id)} | ${severityCell(row)} | ${code(row.package)} | ${code(row.version)} | ${row.fixVersions.map(code).join(", ")} | ${row.images.join(", ")} |`;
    }),
  ];
  if (group.rows.length > shown.length) {
    lines.push("", `And ${group.rows.length - shown.length} more.`);
  }
  return lines;
}

/*
 * How to check an upgrade on one's own machine, for one image of a group.
 */
function checkCommands(group) {
  const image = group.images[0];
  if (image === INFRASTRUCTURE_AGENT) {
    if (isRustAgent(group)) {
      return [
        "cd rust",
        "cargo update -p <crate>   # then sync ee/Rust/Cargo.lock (Scripts/GHA/check_ee_rust_lock.sh)",
        "cargo deny --locked check advisories",
      ];
    }
    return [
      "cd agents/InfrastructureAgent",
      "go get <module>@<fixed version> && go mod tidy   # or the go line, for stdlib",
      "go build ./... && go test ./...",
      "go run golang.org/x/vuln/cmd/govulncheck@latest ./...",
    ];
  }
  const dockerfile = `./${PRODUCT_IMAGES[image].replace(/\.tpl$/, "")}`;
  const target = BUILD_TARGETS[image]
    ? ` --target ${BUILD_TARGETS[image]}`
    : "";
  return [
    "npm run prerun   # renders each Dockerfile from its Dockerfile.tpl",
    `docker build${target} -t oneuptime-check:${image} -f ${dockerfile} .`,
    ...(group.key === BUNDLED_OPENSSL
      ? [
          `syft oneuptime-check:${image} --output cyclonedx-json@1.6=${image}.cdx.json`,
          `node Scripts/Security/AddBundledOpenSsl.js ${image} ${image}.cdx.json`,
          `grype sbom:${image}.cdx.json --only-fixed --fail-on high`,
        ]
      : group.kind === "rust-crate"
        ? [
            `syft oneuptime-check:${image} --output cyclonedx-json@1.6=${image}.cdx.json`,
            `node Scripts/Security/AddRustCrates.js ${image} ${image}.cdx.json`,
            `grype sbom:${image}.cdx.json --only-fixed --fail-on high`,
          ]
        : [`grype oneuptime-check:${image} --only-fixed --fail-on high`]),
  ];
}

/*
 * Exceptions file entries that would accept a group, one per package, for the
 * one who decides it cannot be fixed yet.
 */
function exceptionTemplate(group, { issueUrl, expires }) {
  const byPackage = new Map();
  for (const row of group.rows) {
    const finding = group.findings.find((candidate) => {
      return candidate.id === row.id && candidate.package === row.package;
    });
    const name =
      finding && OS_PACKAGE_TYPES.includes(finding.type) && finding.upstream
        ? finding.upstream
        : row.package;
    if (!byPackage.has(name)) {
      byPackage.set(name, { ids: [], images: [] });
    }
    const entry = byPackage.get(name);
    entry.ids = unique([...entry.ids, row.id]);
    entry.images = unique([...entry.images, ...row.images]).sort(compareImages);
  }

  return [...byPackage.entries()].map(([name, entry]) => {
    return {
      ids: entry.ids,
      package: name,
      images: entry.images,
      expires,
      reason: "Why it can wait, and what will fix it.",
      issue: issueUrl,
    };
  });
}

const UPDATE_OPENSSL =
  "`cargo update -p openssl-src` in `rust/`, then the same version in `ee/Rust/Cargo.lock` (`Scripts/GHA/check_ee_rust_lock.sh` says how)";

const UPDATE_PLAYWRIGHT =
  "raise `playwright` in `packages/BrowserRunner`, with its lock file, and what `cd Tests/Ops && npx jest PlaywrightImage` then names, which has the same version (the end-to-end and mobile suites, and the image that the workflows' browser jobs run in)";

const UPDATE_RUST_CRATE =
  "`cargo update -p <crate>` in `rust/`, then the same version in `ee/Rust/Cargo.lock` (`Scripts/GHA/check_ee_rust_lock.sh` says how)";

function fixSteps(group) {
  const images = group.images.filter((image) => {
    return image !== INFRASTRUCTURE_AGENT;
  });
  const goBinary =
    group.kind === "binary" &&
    group.findings.some((finding) => {
      return finding.type === "go-module";
    })
      ? ` ${code(group.name)} is a Go binary: a release of it built with the fixed versions${
          group.findings.some((finding) => {
            return finding.package === "stdlib";
          })
            ? " (and, for `stdlib`, a newer Go)"
            : ""
        } fixes them.`
      : "";
  let upgrade;
  if (group.key === BUNDLED_OPENSSL) {
    upgrade = [
      `1. Take an \`openssl-src\` with a fixed version of the table, which is the number after its \`+\`: ${UPDATE_OPENSSL}.`,
      "2. Raise the lowest version that the test in `rust/crates/ou-tls/src/level.rs` takes, and run `cargo test -p ou-tls`: it connects to servers of every kind.",
    ];
  } else if (group.key === PLAYWRIGHT_BROWSERS) {
    upgrade = [
      `1. Take the newest Playwright (\`npm view playwright version\`): ${UPDATE_PLAYWRIGHT}.`,
      "2. Synthetic monitors run in these browsers: run the browser runner's tests in its new image, as `.github/workflows/test.browser-runner.yaml` does.",
    ];
  } else if (group.kind === "rust-crate") {
    const safeCrate = group.name.replace(/[^A-Za-z0-9._-]/g, "");
    upgrade = [
      `1. Upgrade ${code(group.name)} to a fixed version of the table: \`cargo update -p ${safeCrate || "<crate>"}\` in \`rust/\`, then the same version in \`ee/Rust/Cargo.lock\` (\`Scripts/GHA/check_ee_rust_lock.sh\` says how).`,
      "2. Run `cargo deny --locked check advisories` in `rust/` and `ee/Rust/`.",
    ];
  } else if (isRustAgent(group)) {
    upgrade = [
      `1. Upgrade the crates in the table: ${UPDATE_RUST_CRATE}.`,
      "2. Run `cargo deny --locked check advisories` in `rust/` and `ee/Rust/`.",
    ];
  } else {
    upgrade = [
      `1. Upgrade what the lines above pin to a version that has the fixed versions in the table: a newer base image, binary or package.${goBinary}`,
      "2. Change what the Ops tests keep in step with it (`IronBank/`, `.oss-scanner/`): `cd Tests/Ops && npx jest IronBank OssScannerImage` names what you missed.",
    ];
  }
  return [
    ...upgrade,
    `3. Check it on your machine${images.length > 1 ? ` (here for ${images[0]}; the same for ${listOf(images.slice(1))})` : ""}:`,
    "",
    "   ```bash",
    ...checkCommands(group).map((line) => {
      return `   ${line}`;
    }),
    "   ```",
    "",
    `4. Open the pull request titled \`fix(security): ...\`, ending its description with \`Closes #<this issue>\`, and add the \`${GATE_LABEL}\` label before your last push: the Build workflow then runs the Vulnerability gate on it, as it does on every release.`,
  ];
}

function exceptionSteps(group, options) {
  const template = exceptionTemplate(group, options);
  return [
    `If it cannot be fixed yet (no release of it has the fix, or the upgrade needs work), accept it for now in ${code(EXCEPTIONS_FILE)}, at most ${MAX_EXCEPTION_DAYS} days ahead, saying why. The release pull request's Vulnerability gate fails on it otherwise.`,
    "",
    "<details><summary>Entries that accept these</summary>",
    "",
    "```json",
    // A backtick in a package name must not end the fence.
    ...JSON.stringify(template, null, 2)
      .replace(/`/g, "")
      .split("\n")
      .slice(1, -1)
      .map((line) => {
        return line.replace(/^ {2}/, "");
      }),
    "```",
    "",
    "</details>",
  ];
}

/*
 * The issue for a group: its title, and a body that starts with the marker the
 * nightly run finds it by.
 */
function renderIssue(group, options) {
  const {
    release,
    repository = DEFAULT_REPOSITORY,
    ref = "main",
    root = REPO_ROOT,
    today = todayUtc(),
    issueUrl = `https://github.com/${repository}/issues/<this issue>`,
  } = options;
  const linkOptions = { repository, ref };
  const exploited =
    group.knownExploited.length > 0
      ? ` CISA lists ${listOf(group.knownExploited.map(code))} as exploited in the wild: fix ${group.knownExploited.length === 1 ? "it" : "them"} first.`
      : "";

  const body = [
    markerFor(group.key),
    `OneUptime ${code(release)} ships ${groupHeading(group)}, with ${plural(group.vulnerabilities, "vulnerability", "vulnerabilities")} (${severityPhrase(group.severityCounts)}) that a newer version fixes.${exploited}`,
    "",
    "| Image | Platforms |",
    "| --- | --- |",
    ...group.images.map((image) => {
      return `| ${image} | ${(group.platforms[image] || []).join(", ")} |`;
    }),
    "",
    "### Vulnerabilities",
    "",
    ...vulnerabilityTable(group),
    "",
    "### Where it comes from",
    "",
    `Lines on ${code(ref)} that likely pin it:`,
    "",
    ...renderHints(sourceHints(group, { root }), linkOptions),
    "",
    "### How to fix it",
    "",
    ...fixSteps(group),
    "",
    ...exceptionSteps(group, { issueUrl, expires: addDays(today, 30) }),
    "",
    "---",
    "",
    `Kept by the nightly [Vulnerability Re-scan](https://github.com/${repository}/blob/${ref}/${RESCAN_WORKFLOW}) of the latest release: it rewrites this while a release still ships these, and closes it once one does not. The advisories are linked, not quoted.`,
  ].join("\n");

  return { title: groupTitle(group), body };
}

/*
 * The gate's advice up to its numbered steps, which are for what a new build
 * alone does not fix.
 */
function clearedByABuild(fixedByABuild, groups, runId) {
  const inTheReleaseBranch =
    "in the release branch like any red check (RELEASING.md, step 5):";
  const why =
    "no line above pins a version of it, and every image takes its distribution's newest packages when it is built";
  if (fixedByABuild.length === 0) {
    return [`Fix it ${inTheReleaseBranch}`, ""];
  }
  if (fixedByABuild.length === groups.length) {
    return [
      `Run this workflow again, all of it, once this run has ended: \`gh run rerun ${runId}\`. Nothing has to be changed: the distribution has each fix, ${why}.`,
      "",
      `Fix what is still listed after that ${inTheReleaseBranch}`,
      "",
    ];
  }
  const names = listOf(
    fixedByABuild.map(({ name }) => {
      return code(name);
    }),
  );
  return [
    `The next build brings the fix of ${names}, with nothing to change: the distribution has it, ${why}.`,
    "",
    `Fix the others ${inTheReleaseBranch}`,
    "",
  ];
}

/*
 * Why Playwright's browsers count this time, and what a release does that
 * cannot wait for the upgrade: it moves every browser suite as well.
 */
function playwrightAdvice(group, { installed, newest }, { today, runId }) {
  return [
    newest === null
      ? `npm did not say which Playwright is the newest, so these count like everything else. While that is still the image's, ${installed}, they do not: run this job again first (\`gh run rerun ${runId} --failed\`).`
      : `The image has Playwright ${installed}, and ${newest} brings a newer browser: ${UPDATE_PLAYWRIGHT}.`,
    "",
    ...exceptionSteps(group, { expires: addDays(today, 30) }),
  ];
}

/*
 * Why nothing can be done about the browsers yet. `where` has the Playwright
 * of this checkout.
 */
function whyTheyWait({ installed, newest, browsers }, where) {
  return browsers === null
    ? `only a newer Playwright brings newer ones, and ${where} has the newest there is, ${installed}`
    : `only a newer Playwright brings newer ones, and the newest there is, ${newest}, brings the same as the ${installed} of ${where}`;
}

/*
 * What the gate found in Playwright's browsers and does not fail on.
 */
function renderWaiting({ waiting, playwright }) {
  if (waiting.length === 0) {
    return [];
  }
  const [group] = groupsOf(waiting);
  const found = plural(
    group.vulnerabilities,
    "vulnerability",
    "vulnerabilities",
  );
  return [
    `### ⚠️ ${found} in the browsers that Playwright brings, which ${group.vulnerabilities === 1 ? "does" : "do"} not stop this release`,
    "",
    `A newer Firefox or Chromium fixes these (${severityPhrase(group.severityCounts)}), but there is nothing to upgrade yet. The browsers in ${listOf(group.images)} are Playwright's own builds: ${whyTheyWait(playwright, "the image")}. Once there is one that does, the gate fails on these like on everything else.`,
    "",
    `<details><summary>What was found in them</summary>`,
    "",
    ...vulnerabilityTable(group),
    "",
    "</details>",
    "",
  ];
}

function renderGate(result, options) {
  const {
    failOn = "high",
    repository = DEFAULT_REPOSITORY,
    ref = "main",
    root = REPO_ROOT,
    today = todayUtc(),
    runId = "<run id>",
  } = options;
  const linkOptions = { repository, ref };
  const groups = groupsOf(result.failing);
  const fixedByABuild = [];
  const lines = ["## Vulnerability gate", ""];

  if (result.errors.length > 0) {
    lines.push(
      `❌ The gate cannot judge this release until these are fixed:`,
      "",
      ...result.errors.map((error) => {
        return `- ${error}`;
      }),
      "",
    );
  }

  if (groups.length === 0) {
    lines.push(
      `✅ No image this release ships has a ${failOn} or more severe vulnerability, or a known exploited one, that a newer version fixes and that ${code(EXCEPTIONS_FILE)} does not accept${result.waiting.length > 0 ? ", but for those that wait for a newer Playwright, below" : ""}.`,
      "",
    );
  } else {
    const vulnerabilities = groups.reduce((total, group) => {
      return total + group.vulnerabilities;
    }, 0);
    lines.push(
      `❌ ${plural(groups.length, "thing", "things")} to upgrade before this release ships: ${plural(vulnerabilities, "vulnerability", "vulnerabilities")} that a newer version fixes, ${failOn} or more severe or known to be exploited.`,
      "",
    );
    for (const group of groups) {
      const hints = sourceHints(group, { root });
      if (comesWithABuild(group, hints)) {
        fixedByABuild.push(group);
      }
      lines.push(
        `### ${groupHeading(group)}`,
        "",
        ...vulnerabilityTable(group),
        "",
        "Where it comes from:",
        "",
        ...renderHints(hints, linkOptions),
        "",
      );
      if (group.key === PLAYWRIGHT_BROWSERS) {
        lines.push(
          ...playwrightAdvice(group, result.playwright, { today, runId }),
          "",
        );
      }
      const expired = unique(
        group.findings
          .map((finding) => {
            return finding.expiredException;
          })
          .filter(Boolean),
      );
      for (const exception of expired) {
        lines.push(
          `Entry ${exception.index} of ${code(EXCEPTIONS_FILE)} (${code(exception.package)}) accepted some of these until ${exception.expires}, and has expired: upgrade, or give the entry a new date and reason.`,
          "",
        );
      }
    }
    lines.push(
      "### How to clear it",
      "",
      ...clearedByABuild(fixedByABuild, groups, runId),
      `1. Upgrade what the lines above pin to a version that has the fixed versions (a newer base image, binary or package), and what the Ops tests keep in step with it (\`IronBank/\`, \`.oss-scanner/\`). For the OpenSSL compiled into OneUptime's own programs: ${UPDATE_OPENSSL}. For a Rust crate: ${UPDATE_RUST_CRATE}.`,
      `2. Or, when no release of it has the fix yet, accept it until a date at most ${MAX_EXCEPTION_DAYS} days ahead in ${code(EXCEPTIONS_FILE)}, with the reason and, if there is one, the issue that tracks it. That file's header (Scripts/Security/ImageVulnerabilities.js) says how.`,
      "",
    );
  }

  lines.push(...renderWaiting(result));

  if (result.accepted.length > 0) {
    const soonest = result.accepted
      .map((finding) => {
        return finding.exception.expires;
      })
      .sort(compareText)[0];
    lines.push(
      `<details><summary>${plural(result.accepted.length, "finding", "findings")} accepted until a date by ${code(EXCEPTIONS_FILE)}, the first until ${soonest}</summary>`,
      "",
      "| Vulnerability | Package | Image | Until | Tracked in |",
      "| --- | --- | --- | --- | --- |",
      ...result.accepted.map((finding) => {
        return `| ${vulnerabilityLink(finding.id)} | ${code(finding.package)} | ${finding.image} | ${finding.exception.expires} | ${finding.exception.issue || ""} |`;
      }),
      "",
      "</details>",
      "",
    );
  }

  if (result.stale.length > 0) {
    lines.push(
      "### Exceptions that match nothing any more",
      "",
      `Remove these IDs from ${code(EXCEPTIONS_FILE)}:`,
      "",
      ...result.stale.map((entry) => {
        return `- entry ${entry.exception.index} (${code(entry.exception.package)}): ${entry.ids.map(code).join(", ")}`;
      }),
      "",
    );
  }

  lines.push(`Checked on ${today}.`);
  return lines.join("\n");
}

// ─── The gate ──────────────────────────────────────────────────────────────

function readExceptionsFile(file, options) {
  let raw;
  try {
    raw = JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    return {
      exceptions: [],
      errors: [`${options.source || file} cannot be read: ${error.message}`],
    };
  }
  return readExceptions(raw, options);
}

/*
 * The gate's verdict on a directory of reports: what fails it and why, and
 * what waits for a newer Playwright (waitForPlaywright).
 */
function gate({
  reports,
  exceptions,
  exceptionErrors = [],
  today,
  failOn = "high",
  requireProductImages = false,
  playwright,
}) {
  const findings = actionableFindings(reports, failOn);
  const result = classify(findings, exceptions, today);
  const { counted, ...held } = waitForPlaywright(result.failing, playwright);
  const errors = [
    ...exceptionErrors,
    ...coverageProblems(reports, { requireProductImages }),
  ];
  return {
    ...result,
    ...held,
    failing: counted,
    errors,
    passed: errors.length === 0 && counted.length === 0,
  };
}

// ─── The issues ────────────────────────────────────────────────────────────

/*
 * The hidden line an issue is found by, its group's key percent-encoded but
 * for what reads plainly in one (binary:/otelcol-contrib stays as it is): a
 * package name from an SBOM cannot end the comment (-->) or mention anyone.
 */
function markerFor(key) {
  const encoded = String(key).replace(/[^A-Za-z0-9._/:+~-]/g, (character) => {
    return encodeURIComponent(character).replace(/[!'()*]/g, (reserved) => {
      return `%${reserved.charCodeAt(0).toString(16).toUpperCase()}`;
    });
  });
  return `<!-- ${MARKER}: ${encoded} -->`;
}

function markerOf(body) {
  const match = new RegExp(`<!-- ${MARKER}: ([A-Za-z0-9._/:+~%-]+) -->`).exec(
    body || "",
  );
  if (!match) {
    return null;
  }
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return null;
  }
}

/*
 * What to do with the issues, from this run's groups and the issues that
 * carry a marker:
 *
 *   - a group with an open issue: update it;
 *   - a group whose last issue was closed as not planned: leave it, someone
 *     decided so;
 *   - a group whose last issue's fix (the commit or pull request that
 *     closed it, closingCommit) the scanned release does not have
 *     (fixShipped says false): leave it, the fix ships in a later release.
 *     A release branch cut before the fix merged, as 17.0.0's was before
 *     #9828's, ships the vulnerability after the issue is closed;
 *   - when that cannot be told (no fix to find, or the lookup failed:
 *     fixShipped says null), a group whose last issue was closed after the
 *     scanned release was published: leave it, as above;
 *   - any other group: create an issue, at most maxNew in one run; one whose
 *     fix shipped and did not clear it says which issue came before;
 *   - an open issue whose group this run did not find: close it.
 *
 * fixShipped is (issue) => true | false | null, asked only of a closed issue
 * that would otherwise be opened again.
 */
function planIssues({
  groups,
  issues,
  publishedAt,
  maxNew = MAX_NEW_ISSUES,
  fixShipped = () => {
    return null;
  },
}) {
  const known = new Map();
  for (const issue of issues) {
    const key = markerOf(issue.body);
    if (!key) {
      continue;
    }
    if (!known.has(key)) {
      known.set(key, { open: null, closed: [] });
    }
    const entry = known.get(key);
    if (String(issue.state).toUpperCase() === "OPEN") {
      if (!entry.open || issue.number < entry.open.number) {
        entry.open = issue;
      }
    } else {
      entry.closed.push(issue);
    }
  }

  const published = publishedAt ? Date.parse(publishedAt) : NaN;
  const actions = [];
  let created = 0;

  for (const group of groups) {
    const entry = known.get(group.key) || { open: null, closed: [] };
    if (entry.open) {
      actions.push({ type: "update", group, issue: entry.open });
      continue;
    }

    const last = [...entry.closed].sort((left, right) => {
      return (
        (Date.parse(right.closedAt) || 0) - (Date.parse(left.closedAt) || 0)
      );
    })[0];
    if (last && String(last.stateReason).toUpperCase() === "NOT_PLANNED") {
      actions.push({
        type: "skip",
        group,
        issue: last,
        reason: `#${last.number} was closed as not planned`,
      });
      continue;
    }
    if (last) {
      const shipped = fixShipped(last);
      if (shipped === false) {
        actions.push({
          type: "skip",
          group,
          issue: last,
          reason: `#${last.number} was closed by a fix this release does not have: it ships in a later one`,
        });
        continue;
      }
      if (
        shipped === null &&
        !Number.isNaN(published) &&
        Date.parse(last.closedAt) > published
      ) {
        actions.push({
          type: "skip",
          group,
          issue: last,
          reason: `#${last.number} was closed after this release was published: its fix ships in the next one`,
        });
        continue;
      }
    }
    if (created >= maxNew) {
      actions.push({
        type: "skip",
        group,
        issue: null,
        reason: `more than ${maxNew} new issues in one run; the next run opens it`,
      });
      continue;
    }
    created += 1;
    actions.push({ type: "create", group, previous: last || null });
  }

  const found = new Set(
    groups.map((group) => {
      return group.key;
    }),
  );
  for (const [key, entry] of known) {
    if (entry.open && !found.has(key)) {
      actions.push({ type: "close", key, issue: entry.open });
    }
  }

  return actions;
}

/*
 * What GitHub recorded about how an issue closed: the closer of its last
 * ClosedEvent, a commit ("Closes #N" in its message) or a pull request
 * ("Closes #N" in its description: the REST "closed" event of such an issue
 * has no commit, as #9828's has none), and the pull requests that mention
 * it, for an issue closed by hand.
 */
const CLOSER_QUERY = `query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      timelineItems(itemTypes: [CLOSED_EVENT, CROSS_REFERENCED_EVENT], last: 100) {
        nodes {
          __typename
          ... on ClosedEvent {
            createdAt
            closer {
              __typename
              ... on Commit { oid }
              ... on PullRequest { mergeCommit { oid } }
            }
          }
          ... on CrossReferencedEvent {
            source {
              __typename
              ... on PullRequest {
                mergedAt
                mergeCommit { oid }
                repository { nameWithOwner }
              }
            }
          }
        }
      }
    }
  }
}`;

/*
 * The commit that fixed a closed issue: the commit that closed it, or the
 * merge of the pull request that closed it. For an issue closed by hand
 * after its fix merged, the merge of the last pull request of this
 * repository that mentions it and merged before it closed. null when there
 * is none.
 */
function closingCommit(gh, { repository, issue }) {
  const [owner, name] = String(repository).split("/");
  const answer = JSON.parse(
    gh([
      "api",
      "graphql",
      "-f",
      `query=${CLOSER_QUERY}`,
      "-f",
      `owner=${owner}`,
      "-f",
      `name=${name}`,
      "-F",
      `number=${issue.number}`,
    ]) || "{}",
  );
  const timeline =
    answer.data &&
    answer.data.repository &&
    answer.data.repository.issue &&
    answer.data.repository.issue.timelineItems;
  const items = (timeline && timeline.nodes) || [];
  const closed = items
    .filter((item) => {
      return item && item.__typename === "ClosedEvent";
    })
    .pop();
  if (!closed) {
    return null;
  }
  const closer = closed.closer || {};
  if (closer.__typename === "Commit") {
    return closer.oid || null;
  }
  if (closer.__typename === "PullRequest") {
    return (closer.mergeCommit && closer.mergeCommit.oid) || null;
  }
  const closedAt = Date.parse(closed.createdAt);
  const merged = items
    .map((item) => {
      return item && item.__typename === "CrossReferencedEvent"
        ? item.source
        : null;
    })
    .filter((source) => {
      return (
        source &&
        source.__typename === "PullRequest" &&
        source.mergeCommit &&
        source.repository &&
        String(source.repository.nameWithOwner).toLowerCase() ===
          String(repository).toLowerCase() &&
        Date.parse(source.mergedAt) <= closedAt
      );
    })
    .sort((a, b) => {
      return Date.parse(a.mergedAt) - Date.parse(b.mergedAt);
    });
  return merged.length > 0 ? merged[merged.length - 1].mergeCommit.oid : null;
}

/*
 * Whether a release has the fix of a closed issue (closingCommit): true when
 * it has, false when it has not, null when that cannot be told (no fix to
 * find, or GitHub did not answer). The compare API says "ahead" or
 * "identical" when the release has the commit, and "behind" or "diverged"
 * when it does not. A release whose pull request was squashed has what is
 * behind that pull request too (ReleaseHistory.js).
 */
function closingCommitShipped(gh, { repository, release, issue }) {
  try {
    const commit = closingCommit(gh, { repository, issue });
    if (!commit || !/^[0-9a-f]{40}$/.test(commit)) {
      return null;
    }
    const isIn = (head) => {
      const status = String(
        gh([
          "api",
          comparePath(repository, commit, head).slice(1),
          "--jq",
          ".status",
        ]) || "",
      ).trim();
      if (!["ahead", "identical", "behind", "diverged"].includes(status)) {
        throw new Error(`GitHub compared ${commit} with ${head}: "${status}"`);
      }
      return isBehind(status);
    };
    return (
      isIn(release) ||
      findReleaseHeads(repository, release, (apiPath) => {
        return JSON.parse(gh(["api", apiPath.slice(1)]));
      })
        .slice(1)
        .some(isIn)
    );
  } catch {
    return null;
  }
}

function issueNumberOf(url) {
  const match = /\/issues\/(\d+)$/.exec(String(url || ""));
  return match ? Number(match[1]) : null;
}

/*
 * The findings the issues are about: every one no exception accepts, and
 * every one an exception accepts unless it names an issue that tracks it
 * elsewhere (as #9709 tracked nginx). An exception that names the group's own
 * issue keeps it open: accepted until a date, still to fix.
 */
function issueFindings({ failing, accepted, issues }) {
  return [
    ...failing,
    ...accepted.filter((finding) => {
      const number = issueNumberOf(finding.exception.issue);
      if (number === null) {
        return true;
      }
      return issues.some((issue) => {
        return (
          issue.number === number && markerOf(issue.body) === groupKey(finding)
        );
      });
    }),
  ];
}

function listIssues(gh) {
  return JSON.parse(
    gh([
      "issue",
      "list",
      "--label",
      ISSUE_LABEL,
      "--state",
      "all",
      "--limit",
      "1000",
      "--json",
      "number,title,body,state,stateReason,closedAt,url,labels,assignees",
    ]) || "[]",
  );
}

/*
 * The priority label an issue about the group gets: p0 when a vulnerability
 * in it is critical or known to be exploited, p1 when the worst is high, and
 * p2 and p3 below that (only a known exploited one opens an issue there).
 */
function priorityOf(group) {
  const counts = group.severityCounts || {};
  if ((group.knownExploited || []).length > 0 || (counts.critical || 0) > 0) {
    return "p0";
  }
  if ((counts.high || 0) > 0) {
    return "p1";
  }
  if ((counts.medium || 0) > 0) {
    return "p2";
  }
  return "p3";
}

function namesOf(entries) {
  return (entries || []).map((entry) => {
    return String(
      (entry && (entry.name || entry.login)) || entry,
    ).toLowerCase();
  });
}

/*
 * What an open issue still needs: its priority label when it has none of
 * p0-p3, and the assignee when nobody is assigned. A priority or an owner
 * someone gave it is theirs to change, so neither is replaced.
 */
function missingTriage(issue, group, assignee) {
  const labels = namesOf(issue.labels);
  const hasPriority = Object.keys(PRIORITY_LABELS).some((name) => {
    return labels.includes(name);
  });
  return {
    label: hasPriority ? null : priorityOf(group),
    assignee:
      assignee && namesOf(issue.assignees).length === 0 ? assignee : null,
  };
}

/*
 * Creates each of the labels named that the repository lacks: `security`,
 * and the priority labels the issues are about to get. Returns the names it
 * created.
 */
function ensureLabels(gh, names) {
  const present = namesOf(
    JSON.parse(
      gh(["label", "list", "--limit", "500", "--json", "name"]) || "[]",
    ),
  );
  const created = [];
  for (const name of unique(names)) {
    if (present.includes(name.toLowerCase())) {
      continue;
    }
    const spec =
      name === ISSUE_LABEL
        ? { color: ISSUE_LABEL_COLOR, description: ISSUE_LABEL_DESCRIPTION }
        : PRIORITY_LABELS[name];
    gh([
      "label",
      "create",
      name,
      "--color",
      spec.color,
      "--description",
      spec.description,
    ]);
    created.push(name);
  }
  return created;
}

/*
 * Opens, rewrites and closes the issues as planIssues says, for the given
 * groups, or for the groups of the failing and accepted findings that no
 * other issue tracks (issueFindings). `gh` is (args: string[]) => string,
 * its standard output. With dryRun it only reads. Every issue it opens gets
 * its priority label and the assignee, and an open one it finds without
 * them gets them (missingTriage).
 */
const ASSIGNEE_ENV_VARIABLE = "VULNERABILITY_ISSUE_ASSIGNEE";

function isAssigneeRejected(error, assignee) {
  if (!assignee || !error) {
    return false;
  }
  const detail =
    `${error.stderr || ""}\n${error.message || ""}`.toLowerCase();
  const login = assignee.toLowerCase();
  return (
    detail.includes("assignee") ||
    detail.includes(`could not resolve to a user with the login of '${login}'`) ||
    detail.includes(`'${login}' not found`) ||
    (detail.includes(login) && detail.includes("not found"))
  );
}

function syncIssues({
  groups,
  failing = [],
  accepted = [],
  release,
  publishedAt,
  repository = DEFAULT_REPOSITORY,
  ref = "main",
  root = REPO_ROOT,
  today = todayUtc(),
  gh,
  dryRun = false,
  maxNew = MAX_NEW_ISSUES,
  runUrl = "",
  assignee = "",
  onWarning = (line) => {
    process.stdout.write(`${line}\n`);
  },
}) {
  const issues = listIssues(gh);
  const actions = planIssues({
    groups: groups || groupsOf(issueFindings({ failing, accepted, issues })),
    issues,
    publishedAt,
    maxNew,
    fixShipped: (issue) => {
      return closingCommitShipped(gh, { repository, release, issue });
    },
  });
  for (const action of actions) {
    if (action.type === "create") {
      action.triage = {
        label: priorityOf(action.group),
        assignee: assignee || null,
      };
    } else if (action.type === "update") {
      action.triage = missingTriage(action.issue, action.group, assignee);
    }
  }
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "vulnerability-issues-"),
  );
  let assigneeRejected = false;
  const runWithAssigneeFallback = (
    effectiveAssignee,
    run,
    onRejectedWithoutAssignee,
  ) => {
    try {
      return run(effectiveAssignee);
    } catch (error) {
      if (
        !effectiveAssignee ||
        assigneeRejected ||
        !isAssigneeRejected(error, effectiveAssignee)
      ) {
        throw error;
      }
      assigneeRejected = true;
      onWarning(
        `::warning title=Vulnerability Re-scan::Could not assign issues to "${effectiveAssignee}" (from repository variable ${ASSIGNEE_ENV_VARIABLE}); continuing without an assignee. Update ${ASSIGNEE_ENV_VARIABLE} to a valid GitHub login.`,
      );
      return onRejectedWithoutAssignee();
    }
  };

  try {
    const labelsNeeded = actions.flatMap((action) => {
      if (action.type === "create") {
        return [ISSUE_LABEL, action.triage.label];
      }
      return action.triage && action.triage.label ? [action.triage.label] : [];
    });
    if (!dryRun && labelsNeeded.length > 0) {
      ensureLabels(gh, labelsNeeded);
    }

    actions.forEach((action, index) => {
      if (action.type === "create" || action.type === "update") {
        const issueUrl = action.issue
          ? action.issue.url ||
            `https://github.com/${repository}/issues/${action.issue.number}`
          : `https://github.com/${repository}/issues/<this issue>`;
        const rendered = renderIssue(action.group, {
          release,
          repository,
          ref,
          root,
          today,
          issueUrl,
        });
        const body =
          action.type === "create" && action.previous
            ? `${rendered.body}\n\nOpened again: #${action.previous.number} was closed, and OneUptime ${release} still ships these.`
            : rendered.body;
        action.title = rendered.title;
        const triage = action.triage || { label: null, assignee: null };
        const effectiveAssignee = assigneeRejected ? null : triage.assignee;
        const triageArgsFor = (selectedAssignee) => {
          if (action.type === "create") {
            return [
              "--label",
              triage.label,
              ...(selectedAssignee ? ["--assignee", selectedAssignee] : []),
            ];
          }
          return [
            ...(triage.label ? ["--add-label", triage.label] : []),
            ...(selectedAssignee ? ["--add-assignee", selectedAssignee] : []),
          ];
        };
        const triageArgs = triageArgsFor(effectiveAssignee);
        const textUnchanged =
          action.type === "update" &&
          action.issue.title === rendered.title &&
          String(action.issue.body || "").trim() === body.trim();

        if (textUnchanged && triageArgs.length === 0) {
          action.type = "unchanged";
          return;
        }
        if (dryRun) {
          return;
        }

        if (textUnchanged) {
          // Only its priority or owner is missing: leave the text be.
          action.type = "triage";
          runWithAssigneeFallback(
            effectiveAssignee,
            (selectedAssignee) => {
              gh([
                "issue",
                "edit",
                String(action.issue.number),
                ...triageArgsFor(selectedAssignee),
              ]);
            },
            () => {
              const fallbackArgs = triageArgsFor(null);
              if (fallbackArgs.length === 0) {
                action.type = "unchanged";
                return;
              }
              gh([
                "issue",
                "edit",
                String(action.issue.number),
                ...fallbackArgs,
              ]);
            },
          );
          return;
        }

        const bodyFile = path.join(directory, `issue-${index}.md`);
        fs.writeFileSync(bodyFile, body);
        if (action.type === "create") {
          const createWithAssignee = (selectedAssignee) => {
            return String(
              gh([
                "issue",
                "create",
                "--title",
                rendered.title,
                "--body-file",
                bodyFile,
                ...ISSUE_LABELS.flatMap((label) => {
                  return ["--label", label];
                }),
                ...triageArgsFor(selectedAssignee),
              ]) || "",
            ).trim();
          };
          action.url = runWithAssigneeFallback(
            effectiveAssignee,
            createWithAssignee,
            () => {
              return createWithAssignee(null);
            },
          );
        } else {
          const editWithAssignee = (selectedAssignee) => {
            gh([
              "issue",
              "edit",
              String(action.issue.number),
              "--title",
              rendered.title,
              "--body-file",
              bodyFile,
              ...triageArgsFor(selectedAssignee),
            ]);
          };
          runWithAssigneeFallback(effectiveAssignee, editWithAssignee, () => {
            editWithAssignee(null);
          });
        }
      } else if (action.type === "close" && !dryRun) {
        const why =
          action.key === PLAYWRIGHT_BROWSERS
            ? `${code(ref)} has the newest browsers that Playwright brings, or OneUptime ${release} ships none with a critical or high vulnerability that a newer one fixes.`
            : `OneUptime ${release} no longer ships a fixable critical or high vulnerability for this that nothing tracks: it was upgraded, or an entry in ${EXCEPTIONS_FILE} names the issue that tracks what is left.`;
        gh([
          "issue",
          "close",
          String(action.issue.number),
          "--reason",
          "completed",
          "--comment",
          `${why}${runUrl ? ` (${runUrl})` : ""}`,
        ]);
      }
    });
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }

  return actions;
}

function renderSync(
  actions,
  { release, dryRun, waiting = [], playwright = null, ref = "main" },
) {
  const lines = [
    `## Vulnerability Re-scan of OneUptime ${release}${dryRun ? " (dry run: nothing written)" : ""}`,
    "",
  ];
  if (waiting.length > 0) {
    const [group] = groupsOf(waiting);
    lines.push(
      `The browsers that Playwright brings, in ${listOf(group.images)}, have ${plural(group.vulnerabilities, "vulnerability", "vulnerabilities")} (${severityPhrase(group.severityCounts)}) that a newer Firefox or Chromium fixes. They get no issue yet: ${whyTheyWait(playwright, code(ref))}.`,
      "",
    );
  }
  if (actions.length === 0) {
    lines.push(
      `No ${waiting.length > 0 ? "other " : ""}fixable critical, high or known exploited vulnerability in what this release ships that nothing tracks, and no issue to close.`,
    );
    return lines.join("\n");
  }
  lines.push(
    "| Thing to upgrade | Images | Vulnerabilities | Issue |",
    "| --- | --- | --- | --- |",
  );
  const would = (done, planned) => {
    return dryRun ? planned : done;
  };
  for (const action of actions) {
    if (action.type === "close") {
      lines.push(
        `| ${code(action.key)} | | | #${action.issue.number}: ${would("closed", "would be closed")} |`,
      );
      continue;
    }
    let issue;
    if (action.type === "create") {
      issue = action.url || would("opened", "would be opened");
    } else if (action.type === "skip") {
      issue = `not opened: ${action.reason}`;
    } else if (action.type === "unchanged") {
      issue = `#${action.issue.number}: unchanged`;
    } else if (action.type === "triage") {
      issue = `#${action.issue.number}: given its priority or owner`;
    } else {
      issue = `#${action.issue.number}: ${would("rewritten", "would be rewritten")}`;
    }
    const exploited =
      action.group.knownExploited.length > 0
        ? `, ${action.group.knownExploited.length} known exploited`
        : "";
    lines.push(
      `| ${code(action.group.name)} | ${action.group.images.join(", ")} | ${severityPhrase(action.group.severityCounts)}${exploited} | ${issue} |`,
    );
  }
  return lines.join("\n");
}

// ─── Command line ──────────────────────────────────────────────────────────

const VALUE_FLAGS = {
  "--reports": "reports",
  "--exceptions": "exceptions",
  "--fail-on": "failOn",
  "--release": "release",
  "--published-at": "publishedAt",
  "--repository": "repository",
  "--ref": "ref",
  "--run-url": "runUrl",
  "--version": "version",
  "--assets": "assets",
  "--today": "today",
  "--max-new-issues": "maxNew",
  "--assignee": "assignee",
};

const BOOLEAN_FLAGS = {
  "--dry-run": "dryRun",
  "--require-product-images": "requireProductImages",
};

const COMMANDS = ["gate", "issues", "release-sboms"];

function parseArgs(argv) {
  const [command, ...rest] = argv;
  if (!COMMANDS.includes(command)) {
    throw new Error(
      `Usage: ImageVulnerabilities.js <${COMMANDS.join("|")}> [options] (its header says which)`,
    );
  }
  const options = { command };
  for (let index = 0; index < rest.length; index += 1) {
    const flag = rest[index];
    if (hasOwn(BOOLEAN_FLAGS, flag)) {
      options[BOOLEAN_FLAGS[flag]] = true;
    } else if (hasOwn(VALUE_FLAGS, flag) && rest[index + 1] !== undefined) {
      options[VALUE_FLAGS[flag]] = rest[index + 1];
      index += 1;
    } else {
      throw new Error(`Unknown or incomplete argument: ${flag}`);
    }
  }

  const required = {
    gate: ["reports"],
    issues: ["reports", "release"],
    "release-sboms": ["version", "assets"],
  }[command];
  for (const name of required) {
    if (!options[name]) {
      const flag = Object.keys(VALUE_FLAGS).find((candidate) => {
        return VALUE_FLAGS[candidate] === name;
      });
      throw new Error(`${command} needs ${flag}`);
    }
  }
  if (options.failOn && !SEVERITIES.includes(options.failOn)) {
    throw new Error(`--fail-on must be one of ${SEVERITIES.join(", ")}`);
  }
  if (options.today && !isDay(options.today)) {
    throw new Error("--today must be a YYYY-MM-DD date");
  }
  if (options.maxNew !== undefined) {
    options.maxNew = Number(options.maxNew);
    if (!Number.isInteger(options.maxNew) || options.maxNew < 0) {
      throw new Error("--max-new-issues must be a whole number");
    }
  }
  if (
    options.assignee !== undefined &&
    !GITHUB_LOGIN_PATTERN.test(options.assignee)
  ) {
    throw new Error("--assignee must be a GitHub login");
  }
  return options;
}

function writeSummary(text, env) {
  if (env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(env.GITHUB_STEP_SUMMARY, `${text}\n`);
  }
}

function realGh(args) {
  return childProcess.execFileSync("gh", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
}

// Its answer alone: why it gave none is left in the run's log.
function realNpm(args) {
  return childProcess.execFileSync("npm", args, {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
    timeout: 120000,
  });
}

/*
 * Runs a command; returns the exit code: 0, or 1 when the gate fails.
 */
function main(
  argv,
  { env = process.env, gh = realGh, npm = realNpm, out = process.stdout } = {},
) {
  const options = parseArgs(argv);
  const repository =
    options.repository ||
    env.GH_REPO ||
    env.GITHUB_REPOSITORY ||
    DEFAULT_REPOSITORY;
  const today = options.today || todayUtc();
  const ref = options.ref || "main";

  if (options.command === "release-sboms") {
    const names = fs
      .readFileSync(options.assets, "utf8")
      .split(/\r?\n/)
      .map((name) => {
        return name.trim();
      })
      .filter(Boolean);
    const selected = releaseSboms(names, options.version);
    out.write(selected.length > 0 ? `${selected.join("\n")}\n` : "");
    return selected.length > 0 ? 0 : 1;
  }

  const reports = readReports(options.reports);
  const exceptionsFile =
    options.exceptions || path.join(REPO_ROOT, EXCEPTIONS_FILE);
  const { exceptions, errors } = readExceptionsFile(exceptionsFile, {
    today,
    repository,
    source: options.exceptions || EXCEPTIONS_FILE,
  });

  const playwright = () => {
    return playwrightVersions(npm);
  };

  if (options.command === "gate") {
    const result = gate({
      reports,
      exceptions,
      exceptionErrors: errors,
      today,
      failOn: options.failOn || "high",
      requireProductImages: Boolean(options.requireProductImages),
      playwright,
    });
    const summary = renderGate(result, {
      failOn: options.failOn || "high",
      repository,
      ref,
      today,
      runId: env.GITHUB_RUN_ID,
    });
    out.write(`${summary}\n`);
    writeSummary(summary, env);
    return result.passed ? 0 : 1;
  }

  // issues: a finding an exception accepts is still to fix, unless the
  // exception names another issue that tracks it (issueFindings).
  if (errors.length > 0) {
    out.write(
      `${errors
        .map((error) => {
          return `::warning title=Vulnerability exceptions::${error}`;
        })
        .join("\n")}\n`,
    );
  }
  const findings = actionableFindings(reports, options.failOn || "high");
  const { counted, ...held } = waitForPlaywright(findings, playwright);
  const { failing, accepted } = classify(counted, exceptions, today);
  const actions = syncIssues({
    failing,
    accepted,
    release: options.release,
    publishedAt: options.publishedAt,
    repository,
    ref,
    today,
    gh,
    dryRun: Boolean(options.dryRun),
    maxNew: options.maxNew === undefined ? MAX_NEW_ISSUES : options.maxNew,
    runUrl: options.runUrl || "",
    assignee: options.assignee || "",
    onWarning: (line) => {
      out.write(`${line}\n`);
    },
  });
  const summary = renderSync(actions, {
    release: options.release,
    dryRun: Boolean(options.dryRun),
    ref,
    ...held,
  });
  out.write(`${summary}\n`);
  writeSummary(summary, env);
  return 0;
}

module.exports = {
  BUILD_TARGETS,
  EXCEPTIONS_FILE,
  GATE_LABEL,
  INFRASTRUCTURE_AGENT,
  ISSUE_LABEL,
  MARKER,
  MAX_EXCEPTION_DAYS,
  MAX_NEW_ISSUES,
  PRIORITY_LABELS,
  PRODUCT_IMAGES,
  SOURCES,
  TEST_IMAGES,
  actionableFindings,
  classify,
  coverageProblems,
  exceptionTemplate,
  findingsOf,
  gate,
  closingCommit,
  closingCommitShipped,
  groupKey,
  groupsOf,
  hintLines,
  issueFindings,
  main,
  markerOf,
  missingTriage,
  parseArgs,
  planIssues,
  playwrightVersions,
  priorityOf,
  readExceptions,
  readReports,
  releaseSboms,
  renderGate,
  renderIssue,
  reportTarget,
  sourceHints,
  syncIssues,
  versionCore,
};

if (require.main === module) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
