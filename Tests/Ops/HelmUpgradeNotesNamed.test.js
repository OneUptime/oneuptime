"use strict";

/**
 * Each entry of the Helm chart's upgrade notes names the release it came with
 * (#22206).
 *
 * Whoever upgrades reads the entries between the version they run and the new
 * one. A change that is merged into main doesn't know its release yet, so its
 * entry says "Unreleased (after 18.7.0)", and nothing put the release in its
 * place: 40 entries still said so in 19.0.0, 27 of them of changes that had
 * come out with 18.4.0 and 18.5.0.
 *
 * The release guide now has a command for it (Scripts/Release/
 * NameUpgradeNotes.js), and this fails in a release's pull request where it
 * was forgotten. On main it fails for a note that says it comes after a
 * version that is no longer the newest: write "Unreleased (after <VERSION>)".
 */

const fs = require("fs");
const os = require("os");
const path = require("path");

const {
  NOTES_PATH,
  nameUpgradeNotes,
  run,
  unreleasedAfter,
} = require("../../Scripts/Release/NameUpgradeNotes");
const { compareVersions } = require("../../Scripts/Install/RunningVersion");

const REPO_ROOT = path.join(__dirname, "..", "..");
const VERSION = fs.readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8").trim();
const NOTES = fs.readFileSync(path.join(REPO_ROOT, NOTES_PATH), "utf8");

// "- **18.5.0** — ...", "- **14.0.0 (2026-09-21)** — ..." or "- **Unreleased (after 19.0.0)** — ...".
const ENTRY =
  /^- \*\*(?:(\d+\.\d+\.\d+)(?: \(\d{4}-\d{2}-\d{2}\))?|Unreleased \(after (\d+\.\d+\.\d+)\))\*\* — \S/;

// 19.1 of 19.1.2: a hotfix takes none of main's notes along.
function minorOf(version) {
  return version.split(".").slice(0, 2).join(".");
}

const NOTES_OF_MAIN = [
  "- **Unreleased (after 19.0.0)** — One.",
  "- **Unreleased (after 19.0.0)** — Two, of",
  "  more than one line: it was Unreleased (after 18.7.0) once.",
  "- **18.5.0** — Three.",
  "",
].join("\n");

describe("The upgrade notes of the Helm chart", () => {
  const entries = NOTES.slice(NOTES.indexOf("\n## Upgrade notes\n"))
    .split("\n## ")[1]
    .split("\n")
    .filter((line) => {
      return line.startsWith("- ");
    });

  test("each names its release, or says after which version it comes", () => {
    expect(entries.length).toBeGreaterThan(40);
    expect(
      entries.filter((line) => {
        return !ENTRY.test(line);
      }),
    ).toEqual([]);
  });

  test("none waits for a release that is out", () => {
    // Red in a release's pull request? node Scripts/Release/NameUpgradeNotes.js
    expect(
      unreleasedAfter(NOTES).filter((after) => {
        return minorOf(after) !== minorOf(VERSION);
      }),
    ).toEqual([]);
  });

  test("the newest is first", () => {
    const versions = entries.map((line) => {
      const [, released, after] = ENTRY.exec(line) || [];
      // What comes after a version is newer than what came with it.
      return released || `${after}1`;
    });

    expect(versions).toEqual(
      [...versions].sort((one, other) => {
        return compareVersions(other, one);
      }),
    );
  });
});

describe("Naming the notes of a release", () => {
  test("a note of main gets the release's version, and the others stay", () => {
    expect(nameUpgradeNotes(NOTES_OF_MAIN, "19.1.0")).toEqual({
      count: 2,
      notes: [
        "- **19.1.0** — One.",
        "- **19.1.0** — Two, of",
        "  more than one line: it was Unreleased (after 18.7.0) once.",
        "- **18.5.0** — Three.",
        "",
      ].join("\n"),
    });
  });

  test("before VERSION is the new version, nothing is named", () => {
    expect(nameUpgradeNotes(NOTES_OF_MAIN, "19.0.0")).toEqual({
      count: 0,
      notes: NOTES_OF_MAIN,
    });
  });

  test("the command writes the file, and says how many it named", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "upgrade-notes-"));
    const file = path.join(root, NOTES_PATH);

    try {
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, NOTES_OF_MAIN);
      fs.writeFileSync(path.join(root, "VERSION"), "19.1.0\n");

      expect(run(root)).toBe(`${NOTES_PATH}: 2 notes come with 19.1.0.`);
      expect(unreleasedAfter(fs.readFileSync(file, "utf8"))).toEqual([]);
      expect(run(root)).toBe(`${NOTES_PATH}: no note waits for 19.1.0.`);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test("the release guide runs it where the version is written", () => {
    const guide = fs.readFileSync(path.join(REPO_ROOT, "RELEASING.md"), "utf8");
    const step = guide.slice(guide.indexOf("### 2. Bump the version"));
    const commands = step.slice(0, step.indexOf("\n```\n"));

    expect(commands).toContain("node Scripts/Release/NameUpgradeNotes.js\n");
    expect(commands).toContain(NOTES_PATH);
  });
});
