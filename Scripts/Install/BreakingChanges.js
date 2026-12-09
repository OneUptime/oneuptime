// The breaking changes between two releases of OneUptime (#12885), from the
// list every release ships: HelmChart/Public/oneuptime/files/
// breaking-changes.json. npm run update prints the ones between the release
// that runs and the one it takes the server to, before it pulls anything.

const fs = require("fs");
const path = require("path");
const { parseVersion, compareVersions } = require("./RunningVersion");
const { warn, stop } = require("./StartOutput");

/*
 * WHY
 *
 * Breaking changes ship in minor releases as well as major ones
 * (RELEASING.md): a change whose title has a `!` is listed under "Breaking
 * changes" in its release's notes, and its title says what anyone who
 * upgrades must do. Going from 18.0.0 to 18.4.0 meant opening four
 * releases' notes on GitHub to find them, and nothing in OneUptime
 * collected them.
 *
 * So every release ships the breaking changes of every release up to it,
 * as its notes list them, in one file: the chart's NOTES.txt prints them on
 * helm upgrade (templates/_breaking-changes.tpl), and npm run update reads
 * the file of the release it updates to - from git, before the checkout
 * moves - and prints the ones in between. Both work with no route to
 * GitHub. Scripts/Release/WriteBreakingChanges.js adds each release's own
 * when it is cut (RELEASING.md), and Tests/Ops/BreakingChanges.test.js
 * holds the file to the version and to the notes.
 *
 * The file:
 *
 *   {
 *     "through": "18.4.0",
 *     "releases": [
 *       { "version": "18.4.0", "breakingChanges": ["Helm: ...", ...] },
 *       ...
 *     ]
 *   }
 *
 * `through` is the release it was written for: every release up to it is
 * in it, newest first, and one with no breaking change is left out.
 *
 * Each title is read from the notes as the daily update check reads them
 * (packages/Common/Types/UpdateCheck/ReleaseNotes.ts): the same rules, in
 * plain JavaScript for a host with no TypeScript, and a test holds the two
 * readers to one answer.
 */

const LEDGER_PATH = "HelmChart/Public/oneuptime/files/breaking-changes.json";

// Where each release's notes are, when the list cannot say.
const RELEASES_URL = "https://github.com/OneUptime/oneuptime/releases";

// As ReleaseNotes.ts: a release lists at most this many, each this long.
const MAX_BREAKING_CHANGES_PER_RELEASE = 50;
const MAX_BREAKING_CHANGE_LENGTH = 500;

// "## ⚠️ Breaking changes", whatever marks it.
const BREAKING_HEADING = /^##\s+(?:\S+\s+)?Breaking changes\s*$/i;

// The next section: another heading, or the folded Maintenance section.
const SECTION_END = /^(#{1,2}\s|<details>)/i;

// "- **Area:** text"
const AREA_AND_TEXT = /^[-*]\s+\*\*(.+?):\*\*\s+(.+)$/;

// "- **Area**", the changes of an area of more than one under it.
const AREA_ALONE = /^[-*]\s+\*\*(.+?)\*\*\s*$/;

// "  - text", under an area.
const NESTED_ITEM = /^\s+[-*]\s+(.+)$/;

// "- text", a change with no area.
const TOP_ITEM = /^[-*]\s+(.+)$/;

// A commit the notes link to: "[abc1234](https://github.com/...)".
const COMMIT_LINK = /\[([0-9a-f]{7,40})\]\([^)]*\)/g;

/*
 * The text of a title as a person reads it: the notes' escapes taken off
 * ("\*" is "*"), a code span's backticks too, and a commit link as its
 * short hash.
 */
const toPlainText = (markdown) => {
  return String(markdown)
    .replace(COMMIT_LINK, "$1")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/\\([\\*_~[\]`])/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
};

// The breaking changes release notes list, in their order; none without the section.
const getBreakingChanges = (notes) => {
  if (typeof notes !== "string" || !notes) {
    return [];
  }

  const lines = notes.split(/\r?\n/);
  const start = lines.findIndex((line) => {
    return BREAKING_HEADING.test(line.trim());
  });

  if (start === -1) {
    return [];
  }

  const changes = [];
  let area = null;

  const add = (text) => {
    const plain = toPlainText(text);

    if (plain && changes.length < MAX_BREAKING_CHANGES_PER_RELEASE) {
      changes.push(plain.substring(0, MAX_BREAKING_CHANGE_LENGTH));
    }
  };

  for (const line of lines.slice(start + 1)) {
    if (SECTION_END.test(line.trim())) {
      break;
    }

    const areaAndText = AREA_AND_TEXT.exec(line);

    if (areaAndText) {
      area = null;
      add(`${areaAndText[1]}: ${areaAndText[2]}`);
      continue;
    }

    const areaAlone = AREA_ALONE.exec(line);

    if (areaAlone) {
      area = areaAlone[1] || null;
      continue;
    }

    const nested = NESTED_ITEM.exec(line);

    if (nested) {
      add(area ? `${area}: ${nested[1]}` : String(nested[1]));
      continue;
    }

    const top = TOP_ITEM.exec(line);

    if (top) {
      area = null;
      add(String(top[1]));
    }
  }

  return changes;
};

// A version as the list writes it: "18.4.0", never "v18.4.0", never a pre-release.
const releaseVersionOf = (value) => {
  const version = parseVersion(value);

  return version && /^\d+\.\d+\.\d+$/.test(version) ? version : null;
};

/*
 * The list as a file holds it, read strictly: { through, releases } with
 * the releases newest first and none without a breaking change, or null
 * when it is not one.
 */
const parseLedger = (text) => {
  let value = null;

  try {
    value = JSON.parse(String(text));
  } catch (_error) {
    return null;
  }

  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const through = releaseVersionOf(value.through);

  if (!through || !Array.isArray(value.releases)) {
    return null;
  }

  const seen = new Set();
  const releases = [];

  for (const entry of value.releases) {
    const version =
      entry && typeof entry === "object"
        ? releaseVersionOf(entry.version)
        : null;
    const changes =
      version && Array.isArray(entry.breakingChanges)
        ? entry.breakingChanges
            .filter((change) => {
              return typeof change === "string" && change.trim();
            })
            .map((change) => {
              return change.trim().substring(0, MAX_BREAKING_CHANGE_LENGTH);
            })
            .slice(0, MAX_BREAKING_CHANGES_PER_RELEASE)
        : [];

    if (version && changes.length > 0 && !seen.has(version)) {
      seen.add(version);
      releases.push({ version: version, breakingChanges: changes });
    }
  }

  releases.sort((left, right) => {
    return compareVersions(right.version, left.version);
  });

  return { through: through, releases: releases };
};

// The list as a file holds it, formatted as the repository keeps it.
const formatLedger = (ledger) => {
  return `${JSON.stringify(
    {
      through: ledger.through,
      releases: ledger.releases.map((release) => {
        return {
          version: release.version,
          breakingChanges: release.breakingChanges,
        };
      }),
    },
    null,
    2,
  )}\n`;
};

// The releases above `from`, up to `to`, with a breaking change: newest first.
const between = (ledger, from, to) => {
  return ledger.releases.filter((release) => {
    return (
      compareVersions(release.version, from) > 0 &&
      compareVersions(release.version, to) <= 0
    );
  });
};

const countOf = (releases) => {
  return releases.reduce((count, release) => {
    return count + release.breakingChanges.length;
  }, 0);
};

/*
 * The list a commit ships, read with git before the checkout moves to it;
 * with no commit, the checkout's own. Null when there is none - a release
 * from before it - or it cannot be read.
 */
const readLedgerAt = (options) => {
  const given = options || {};

  if (given.commit && given.runGit) {
    const result = given.runGit(["show", `${given.commit}:${LEDGER_PATH}`], {
      cwd: given.cwd,
    });

    return result && !result.error && result.status === 0
      ? parseLedger(result.stdout)
      : null;
  }

  const fileSystem = given.fileSystem || fs;

  try {
    return parseLedger(
      fileSystem.readFileSync(path.join(given.cwd, LEDGER_PATH), "utf8"),
    );
  } catch (_error) {
    return null;
  }
};

/*
 * What npm run update prints about the breaking changes between `from` and
 * `to`: a line that counts them, then each release's, newest first, each
 * with the title its notes give it. Empty when there are none. A list
 * written for a release older than `to` says it stops there.
 */
const describeBreakingChanges = (ledger, from, to) => {
  const releases = between(ledger, from, to);
  const count = countOf(releases);
  const lines = [];

  if (count > 0) {
    lines.push(
      warn(
        `${count} ${count === 1 ? "breaking change" : "breaking changes"} between ${from} and ${to}. ${count === 1 ? "Its title says" : "Each title says"} what to do:`,
      ),
    );

    for (const release of releases) {
      lines.push(`    ${release.version}`);

      for (const change of release.breakingChanges) {
        lines.push(`      - ${change}`);
      }
    }
  }

  if (compareVersions(ledger.through, to) < 0) {
    lines.push(
      warn(
        `The list of breaking changes that ${to} ships stops at ${ledger.through}: read the notes of the releases after it before you go on: ${RELEASES_URL}`,
      ),
    );
  }

  if (count > 0) {
    lines.push(`    Each release's notes say more: ${RELEASES_URL}`);
  }

  return { count: count, lines: lines };
};

/*
 * Before npm run update backs anything up, pulls an image or moves the
 * checkout: prints the breaking changes between the release that runs and
 * the one the update takes it to, and asks whether to go on. "n" stops the
 * update with nothing changed. A run with nobody at the terminal (CI, a
 * cron job, a pipe) prints them and goes on, as it does past the backup
 * question. Returns { ok, action }.
 *
 * `command` is the one the person ran, npm run update by default: npm run
 * upgrade runs these checks first (Upgrade.js), and the question and the
 * stop name it, so its own steps are not skipped by running npm run update
 * again (#13098).
 */
const reviewBreakingChanges = (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const command = given.command || "npm run update";
  const action = /\bupgrade$/.test(command) ? "upgrade" : "update";
  const from = releaseVersionOf(given.from);
  const to = releaseVersionOf(given.to);

  if (!from || !to || compareVersions(to, from) <= 0) {
    return { ok: true, action: "no-update" };
  }

  if (!given.ledger) {
    log(
      warn(
        `${to} ships no list of the breaking changes since ${from}, so read each release's notes before you go on: ${RELEASES_URL}`,
      ),
    );
    return { ok: true, action: "unknown" };
  }

  const described = describeBreakingChanges(given.ledger, from, to);

  for (const line of described.lines) {
    log(line);
  }

  if (described.count === 0) {
    return { ok: true, action: "none" };
  }

  if (!given.isInteractive) {
    return { ok: true, action: "listed" };
  }

  const answer = String(
    (given.prompt ? given.prompt(`Go on with the ${action}? [Y/n]: `) : "") ||
      "",
  )
    .trim()
    .toLowerCase();

  if (answer === "" || answer === "y" || answer === "yes") {
    return { ok: true, action: "confirmed" };
  }

  log(
    stop(
      `${action.charAt(0).toUpperCase()}${action.slice(1)} stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run ${command} again.`,
    ),
  );
  return { ok: false, action: "stopped" };
};

module.exports = {
  LEDGER_PATH,
  RELEASES_URL,
  MAX_BREAKING_CHANGES_PER_RELEASE,
  MAX_BREAKING_CHANGE_LENGTH,
  toPlainText,
  getBreakingChanges,
  parseLedger,
  formatLedger,
  between,
  countOf,
  readLedgerAt,
  describeBreakingChanges,
  reviewBreakingChanges,
};
