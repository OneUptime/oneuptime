#!/usr/bin/env node

/*
 * Adds a release's breaking changes to the list every release ships
 * (HelmChart/Public/oneuptime/files/breaking-changes.json, #12885), as its
 * notes will list them. Run when a release is cut (RELEASING.md, "Bump the
 * version"): the list has to be in the release's commit, for npm run update
 * reads it from git and helm upgrade from the chart packaged from it.
 *
 * The release's own are read as Scripts/Release/GenerateReleaseNotes.js
 * reads them: the pull requests and the commits pushed straight to main
 * between the release before it and the commit it is built from, a change
 * whose title has a `!` being a breaking one. They are written into notes
 * as that script writes them, then read back as Scripts/Install/
 * BreakingChanges.js reads any release's notes, so each title is the
 * release page's. A published release the list lacks - one cut before the
 * list, or without this step - is read from its published notes.
 *
 * Usage:
 *
 *   GH_TOKEN=$(gh auth token) node Scripts/Release/WriteBreakingChanges.js \
 *     --to release-14.0.106
 *
 * Options:
 *   --version <x.y.z>    the release (default: the VERSION file)
 *   --to <ref>           the commit it is built from, as GitHub knows it: the
 *                        release branch once pushed (default: main)
 *   --from <tag>         the release before it (default: the newest
 *                        published release older than --version)
 *   --repo <owner/name>  the repository (default: OneUptime/oneuptime)
 *
 * Run it again after a fix lands on the release branch: the release's entry
 * is written anew each time.
 */

const fs = require("fs");
const path = require("path");
const {
  SECTIONS,
  buildEntries,
  createGitHub,
  findPreviousRelease,
  findPullRequestsOfCommits,
  listCommits,
  renderEntries,
  sleepFor,
  sortChanges,
} = require("./GenerateReleaseNotes");
const {
  LEDGER_PATH,
  formatLedger,
  getBreakingChanges,
  parseLedger,
} = require("../Install/BreakingChanges");
const { compareVersions, parseVersion } = require("../Install/RunningVersion");

const ROOT = path.join(__dirname, "..", "..");
const VERSION_FILE = path.join(ROOT, "VERSION");
const DEFAULT_REPOSITORY = "OneUptime/oneuptime";
const RELEASE_VERSION = /^\d+\.\d+\.\d+$/;

function parseArguments(argumentList) {
  const options = {
    version: null,
    from: null,
    to: "main",
    repository: DEFAULT_REPOSITORY,
  };
  const withValue = new Map([
    ["--version", "version"],
    ["--from", "from"],
    ["--to", "to"],
    ["--repo", "repository"],
  ]);

  for (let index = 0; index < argumentList.length; index += 1) {
    const argument = argumentList[index];

    if (withValue.has(argument) && index + 1 < argumentList.length) {
      index += 1;
      options[withValue.get(argument)] = argumentList[index];
    } else {
      throw new Error(`Unknown or incomplete option: ${argument}`);
    }
  }

  if (!/^[\w.-]+\/[\w.-]+$/.test(options.repository)) {
    throw new Error(`"${options.repository}" is not an owner/name repository`);
  }

  return options;
}

// The breaking changes as the release page will list them, from its changes.
function breakingChangesOf(changes, repository) {
  const breaking = buildEntries(changes, repository).filter((entry) => {
    return entry.section === "breaking";
  });

  if (breaking.length === 0) {
    return [];
  }

  const section = SECTIONS.find((candidate) => {
    return candidate.key === "breaking";
  });

  return getBreakingChanges(
    `## ${section.title}\n\n${renderEntries(breaking)}\n`,
  );
}

/*
 * The list with the release's entry, and with each published release it
 * lacked: { ledger, added } where added names the releases written.
 */
function withRelease({ ledger, version, breakingChanges, published }) {
  const byVersion = new Map(
    ledger.releases.map((release) => {
      return [release.version, release];
    }),
  );
  const added = [];

  // Releases published since the list was last written, from their notes.
  for (const release of published) {
    const tag = parseVersion(release.tag_name);

    if (
      !tag ||
      !RELEASE_VERSION.test(tag) ||
      release.draft ||
      release.prerelease ||
      compareVersions(tag, ledger.through) <= 0 ||
      compareVersions(tag, version) >= 0
    ) {
      continue;
    }

    const changes = getBreakingChanges(release.body);

    if (changes.length > 0) {
      byVersion.set(tag, { version: tag, breakingChanges: changes });
      added.push(tag);
    }
  }

  byVersion.delete(version);

  if (breakingChanges.length > 0) {
    byVersion.set(version, {
      version: version,
      breakingChanges: breakingChanges,
    });
  }

  added.push(version);

  return {
    ledger: {
      through:
        compareVersions(version, ledger.through) > 0 ? version : ledger.through,
      releases: [...byVersion.values()].sort((left, right) => {
        return compareVersions(right.version, left.version);
      }),
    },
    added: added,
  };
}

async function run(options, tools = {}) {
  const version = (
    options.version || fs.readFileSync(VERSION_FILE, "utf8")
  ).trim();

  if (!RELEASE_VERSION.test(version)) {
    throw new Error(`"${version}" is not a release version`);
  }

  if (!tools.token) {
    throw new Error("Set GH_TOKEN or GITHUB_TOKEN to read the repository");
  }

  const ledgerFile = tools.ledgerFile || path.join(ROOT, LEDGER_PATH);
  const ledger = parseLedger(fs.readFileSync(ledgerFile, "utf8"));

  if (!ledger) {
    throw new Error(`${LEDGER_PATH} is not a list of breaking changes`);
  }

  const github = createGitHub({
    token: tools.token,
    fetcher: tools.fetcher || fetch,
    sleep: tools.sleep || sleepFor,
  });
  const published = await github.rest(
    `/repos/${options.repository}/releases?per_page=100`,
  );
  const previous = options.from || findPreviousRelease(published, version);

  if (!previous) {
    throw new Error(`No published release is older than ${version}`);
  }

  const commits = await listCommits(
    github,
    options.repository,
    previous,
    options.to,
  );
  const changes = sortChanges(
    commits,
    await findPullRequestsOfCommits(github, options.repository, commits),
  );
  const breakingChanges = breakingChangesOf(changes, options.repository);
  const written = withRelease({
    ledger: ledger,
    version: version,
    breakingChanges: breakingChanges,
    published: published,
  });

  fs.writeFileSync(ledgerFile, formatLedger(written.ledger));

  const log = tools.log || console.log;

  log(
    `${version}: ${breakingChanges.length} ${breakingChanges.length === 1 ? "breaking change" : "breaking changes"} since ${previous}.`,
  );

  for (const change of breakingChanges) {
    log(`  - ${change}`);
  }

  log(
    `${LEDGER_PATH} now runs through ${written.ledger.through}${written.added.length > 1 ? `, with ${written.added.slice(0, -1).join(", ")} read from their notes` : ""}. Commit it with the version.`,
  );

  return written;
}

async function main() {
  await run(parseArguments(process.argv.slice(2)), {
    token: process.env.GH_TOKEN || process.env.GITHUB_TOKEN,
  });
}

if (require.main === module) {
  main().catch((error) => {
    console.error(`WriteBreakingChanges: ${error.message}`);
    process.exit(1);
  });
}

module.exports = {
  breakingChangesOf,
  parseArguments,
  run,
  withRelease,
};
