#!/usr/bin/env node

/*
 * Puts a release's version on the Helm chart's upgrade notes that come with
 * it (HelmChart/Public/oneuptime/docs/upgrade-notes.md, #22206).
 *
 * A change that is merged into main doesn't know its release yet, so its note
 * says which version it comes after: "- **Unreleased (after 19.0.0)** - ...".
 * Run in the release branch once VERSION is the new version (RELEASING.md,
 * "Bump the version"): every note that is there comes with that release.
 *
 * Usage:
 *
 *   node Scripts/Release/NameUpgradeNotes.js
 */

const fs = require("fs");
const path = require("path");
const { compareVersions } = require("../Install/RunningVersion");

const ROOT = path.join(__dirname, "..", "..");
const NOTES_PATH = "HelmChart/Public/oneuptime/docs/upgrade-notes.md";

const UNRELEASED = /^- \*\*Unreleased \(after (\d+\.\d+\.\d+)\)\*\*/gm;

// The version each note without a release of its own comes after.
function unreleasedAfter(notes) {
  return Array.from(notes.matchAll(UNRELEASED), (match) => {
    return match[1];
  });
}

/*
 * The notes with `version` on each that waits for a release. A note after
 * `version` itself is the next release's, and stays as it is.
 */
function nameUpgradeNotes(notes, version) {
  let count = 0;

  const named = notes.replace(UNRELEASED, (label, after) => {
    if (compareVersions(after, version) >= 0) {
      return label;
    }

    count++;
    return `- **${version}**`;
  });

  return { notes: named, count };
}

function run(root) {
  const file = path.join(root, NOTES_PATH);
  const version = fs.readFileSync(path.join(root, "VERSION"), "utf8").trim();
  const { notes, count } = nameUpgradeNotes(
    fs.readFileSync(file, "utf8"),
    version,
  );

  if (count > 0) {
    fs.writeFileSync(file, notes);
  }

  return `${NOTES_PATH}: ${count === 0 ? "no note waits for" : `${count} ${count === 1 ? "note comes" : "notes come"} with`} ${version}.`;
}

if (require.main === module) {
  console.log(run(ROOT));
}

module.exports = { NOTES_PATH, nameUpgradeNotes, run, unreleasedAfter };
