"use strict";

/**
 * The Helm chart's upgrade notes name every major version (#12886).
 *
 * The chart's installation guide sends every upgrader to its upgrade notes,
 * "since breaking changes are documented there". Those notes opened with
 * "It's usually safe to upgrade to the latest version", and after the
 * unreleased entries went straight to 14.0.0: nothing of 15, 16, 17 or 18,
 * and not the upgrade guide's first rule, one major version at a time. The
 * product's upgrade guide (installation/upgrading) has a section for each
 * major version, Helm's steps among them.
 *
 * So the notes now open with that rule, and "Major versions" lists every
 * major version the guide has a section for, newest first, each linking to
 * its section with what a Helm install must do. This fails when the guide
 * gains a section the notes do not list: write its line, with what it asks
 * of a Helm install, or "Nothing.".
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const GUIDE =
  "packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md";
const CHART_DOCS = "HelmChart/Public/oneuptime/docs";
const NOTES = `${CHART_DOCS}/upgrade-notes.md`;
const GUIDE_URL = "https://oneuptime.com/docs/installation/upgrading";

// "## Upgrading from OneUptime 17 → 18", a version section of the guide.
const GUIDE_SECTION = /^## Upgrading from OneUptime (\d+) → (\d+)$/;

// "- **[17 → 18](https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-17-18)** — ...".
const NOTES_ENTRY =
  /^- \*\*\[(\d+) → (\d+)\]\((https:\/\/oneuptime\.com\/docs\/installation\/upgrading#[a-z0-9-]+)\)\*\* — (\S.*)$/;

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// The text between a "## " heading and the next one.
function section(markdown, heading) {
  const lines = markdown.split("\n");
  const start = lines.indexOf(heading);

  expect({ heading, found: start !== -1 }).toEqual({ heading, found: true });

  const rest = lines.slice(start + 1);
  const end = rest.findIndex((line) => {
    return line.startsWith("## ");
  });

  return (end === -1 ? rest : rest.slice(0, end)).join("\n");
}

// Prose as one line, however the source wraps it.
function unwrapped(markdown) {
  return markdown.replace(/\s+/g, " ");
}

// A Markdown list's items, each on one line, as the source wraps them.
function listItems(markdown) {
  const items = [];

  for (const line of markdown.split("\n")) {
    if (line.startsWith("- ")) {
      items.push(line);
    } else if (/^\s+\S/.test(line) && items.length > 0) {
      items[items.length - 1] += ` ${line.trim()}`;
    }
  }

  return items;
}

// The guide's version sections, newest first: { from, to }.
function guideSections() {
  return read(GUIDE)
    .split("\n")
    .map((line) => {
      return line.match(GUIDE_SECTION);
    })
    .filter(Boolean)
    .map((match) => {
      return { from: Number(match[1]), to: Number(match[2]) };
    });
}

function notesEntries() {
  return listItems(section(read(NOTES), "## Major versions")).map((item) => {
    const match = item.match(NOTES_ENTRY);

    expect({ item, isEntry: Boolean(match) }).toEqual({ item, isEntry: true });

    return {
      from: Number(match[1]),
      to: Number(match[2]),
      link: match[3],
      text: match[4],
    };
  });
}

describe("the Helm chart's upgrade notes name every major version", () => {
  test("the guide has its version sections, one major at a time", () => {
    const sections = guideSections();

    expect(sections.length).toBeGreaterThanOrEqual(11);
    for (const { from, to } of sections) {
      expect(to).toBe(from + 1);
    }
  });

  test("Major versions lists every version section of the guide, newest first, and only those", () => {
    expect(
      notesEntries().map(({ from, to }) => {
        return { from, to };
      }),
    ).toEqual(guideSections());
  });

  test("each links to its section of the guide, under the anchor the guide's own table uses", () => {
    const guide = read(GUIDE);

    for (const { from, to, link } of notesEntries()) {
      const anchor = `upgrading-from-oneuptime-${from}-${to}`;

      expect(link).toBe(`${GUIDE_URL}#${anchor}`);
      expect({ anchor, inGuideTable: guide.includes(`(#${anchor})`) }).toEqual({
        anchor,
        inGuideTable: true,
      });
    }
  });

  test("each says what it asks of a Helm install, or that it asks nothing", () => {
    for (const { from, to, text } of notesEntries()) {
      expect({ from, to, says: text.length > 0 }).toEqual({
        from,
        to,
        says: true,
      });
    }
  });

  test("names what the guide asks of Helm installs, for the newest majors", () => {
    const entries = new Map(
      notesEntries().map((entry) => {
        return [`${entry.from} → ${entry.to}`, entry.text];
      }),
    );

    // 19: the backup check-in command after leaving Node.js.
    expect(entries.get("18 → 19")).toContain("`oneuptime backup-check-in`");
    // 18: a probe that checks apps inside your network, in the chart's words.
    expect(entries.get("17 → 18")).toContain(
      "`probes.<key>.allowPrivateNetworkMonitors: true`",
    );
    expect(read(GUIDE)).toContain("`probes.<key>.allowPrivateNetworkMonitors`");
    // 16: roll back only within a day.
    expect(entries.get("15 → 16")).toContain("roll back only within a day");
    // 14: the chart's edition switch and the global Runner's KEDA values.
    expect(entries.get("13 → 14")).toContain("`image.type`");
    expect(entries.get("13 → 14")).toContain("`globalRunner.keda`");
  });
});

describe("the Helm chart's docs say to take major versions one at a time", () => {
  test("the upgrade notes open with the rule, not with upgrading to the latest", () => {
    const releases = unwrapped(section(read(NOTES), "## Releases"));

    expect(releases).toContain("**Take major versions one at a time**");
    expect(releases).not.toContain("upgrade to the latest version.");
    expect(releases).toContain("(#major-versions)");
  });

  test("the installation guide points at the notes for each major version", () => {
    const upgrading = unwrapped(
      section(read(`${CHART_DOCS}/installation.md`), "## Upgrading"),
    );

    expect(upgrading).toContain("Upgrade one major version at a time.");
    expect(upgrading).toContain("(upgrade-notes.md#major-versions)");
  });
});
