import ReleaseNotesUtil, {
  MAX_BREAKING_CHANGE_LENGTH,
  MAX_BREAKING_CHANGES_PER_RELEASE,
} from "../../../Types/UpdateCheck/ReleaseNotes";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE BREAKING CHANGES A RELEASE'S NOTES LIST (#12885).
 *
 * Scripts/Release/GenerateReleaseNotes.js writes every release's notes, with
 * a "Breaking changes" section for each change whose title has a `!`. The
 * daily update check reads it from the releases above the version that runs
 * (ReleaseNotesUtil), and Scripts/Install/BreakingChanges.js reads it for the
 * list the chart and `npm run update` ship. This holds both readers to real
 * notes - every release that listed breaking changes up to 18.3.0, trimmed
 * after the section that follows them (read on 2026-12-04) - to the list the
 * repository ships, and to one answer for anything a person may write.
 */

type ReleaseNotesFixture = {
  tag_name: string;
  published_at: string;
  body: string;
};

type Ledger = {
  through: string;
  releases: Array<{ version: string; breakingChanges: Array<string> }>;
};

type ScriptReader = {
  LEDGER_PATH: string;
  MAX_BREAKING_CHANGES_PER_RELEASE: number;
  MAX_BREAKING_CHANGE_LENGTH: number;
  getBreakingChanges: (notes: unknown) => Array<string>;
  toPlainText: (markdown: string) => string;
  parseLedger: (text: string) => Ledger | null;
};

// <repo>/packages/Common/Tests/Types/UpdateCheck -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

// The reader `npm run update` and the release script use.
function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

const script: ScriptReader = requireScript<ScriptReader>(
  "Scripts/Install/BreakingChanges.js",
);

const NOTES: Array<ReleaseNotesFixture> = JSON.parse(
  fs.readFileSync(
    path.join(__dirname, "Fixtures", "OneUptimeReleaseNotes.json"),
    "utf8",
  ),
) as Array<ReleaseNotesFixture>;

const versionOf: (notes: ReleaseNotesFixture) => string = (
  notes: ReleaseNotesFixture,
): string => {
  return notes.tag_name.replace(/^v/, "");
};

// What a person may write in the section, and around it.
const WRITTEN: Array<[string, string]> = [
  ["no notes", ""],
  ["no section", "## 🚀 Features\n\n- **Monitors:** New (#1)\n"],
  [
    "an area, its text and its pull request",
    "## ⚠️ Breaking changes\n\n- **Forms:** Require incident create permissions to configure forms (#11833)\n",
  ],
  [
    "an area of more than one",
    "## ⚠️ Breaking changes\n\n- **Security**\n  - Keep the keys encrypted (#9281)\n  - Webhook addresses are encrypted at rest (#9282)\n- A change with no area (#9300)\n",
  ],
  [
    "escapes, code and a commit link",
    "## ⚠️ Breaking changes\n\n- **On-Call:** Let POST /api/acknowledge/\\* through, and set `ONEUPTIME_HTTP_HOST` ([b278bcf](https://github.com/OneUptime/oneuptime/commit/b278bcf0000000000000000000000000000000000))\n",
  ],
  [
    "the section's end: a heading",
    "## ⚠️ Breaking changes\n\n- **API:** One\n\n## ✨ New and improved\n\n- **API:** Not breaking\n",
  ],
  [
    "the section's end: the folded maintenance",
    "## ⚠️ Breaking changes\n\n- **API:** One\n<details>\n<summary>Maintenance</summary>\n\n- **CI:** Not breaking\n</details>\n",
  ],
  [
    "Windows line ends, and a heading with no mark",
    "## Breaking changes\r\n\r\n- **API:** One\r\n- **Helm**\r\n  - Two\r\n",
  ],
  [
    "prose, and nested items with no area",
    "## ⚠️ Breaking changes\n\nRead these first.\n\n  - Nested, with no area\n- **Area**\n\n- Plain\n",
  ],
  [
    "a heading in the middle of a line is no section",
    "Notes about ## ⚠️ Breaking changes\n- **API:** Not a section\n",
  ],
];

describe("real release notes", () => {
  test("each release that lists breaking changes reads as the list the repository ships", () => {
    const ledger: Ledger | null = script.parseLedger(
      fs.readFileSync(path.join(REPOSITORY_ROOT, script.LEDGER_PATH), "utf8"),
    );

    expect(ledger).not.toBeNull();

    for (const notes of NOTES) {
      const shipped: Array<string> =
        ledger!.releases.find((release: { version: string }): boolean => {
          return release.version === versionOf(notes);
        })?.breakingChanges || [];

      expect({
        version: versionOf(notes),
        breakingChanges: ReleaseNotesUtil.getBreakingChanges(notes.body),
      }).toEqual({ version: versionOf(notes), breakingChanges: shipped });
    }
  });

  test("18.0.0's read whole, with each area before its changes", () => {
    const notes: ReleaseNotesFixture = NOTES.find(
      (candidate: ReleaseNotesFixture): boolean => {
        return versionOf(candidate) === "18.0.0";
      },
    )!;

    expect(ReleaseNotesUtil.getBreakingChanges(notes.body)).toEqual([
      "Security: OpenID Connect sign-in refuses an email address the identity provider says it has not verified (GHSA-8gwc-w386-fh6w) (#11077)",
      "Security: Synthetic monitors no longer reach cloud metadata, loopback or private networks a probe does not allow (GHSA-9rx7-vwfj-whp7) (#11102)",
      "Security: List your internal proxies under Trusted Proxies to keep automatic blocks behind them; a TCP proxy can't choose who is blamed, new projects trust no unlisted private address, and Google's front ends are never blocked (#11465)",
      "Cloud: A OneUptime label no longer makes a resource non-production for off-hours schedules and AI rules that act without asking (#11364)",
      "Helm: Valkey refuses writes at a memory cap instead of growing until it is killed, and a busy Valkey is no longer restarted (#11421)",
    ]);
  });

  test("a release with none lists none", () => {
    for (const version of ["18.3.0", "18.2.1"]) {
      const notes: ReleaseNotesFixture = NOTES.find(
        (candidate: ReleaseNotesFixture): boolean => {
          return versionOf(candidate) === version;
        },
      )!;

      expect(ReleaseNotesUtil.getBreakingChanges(notes.body)).toEqual([]);
    }
  });
});

describe("what a person may write", () => {
  test("reads each as the notes mean it", () => {
    const read: (index: number) => Array<string> = (
      index: number,
    ): Array<string> => {
      return ReleaseNotesUtil.getBreakingChanges(WRITTEN[index]![1]);
    };

    expect(read(0)).toEqual([]);
    expect(read(1)).toEqual([]);
    expect(read(2)).toEqual([
      "Forms: Require incident create permissions to configure forms (#11833)",
    ]);
    expect(read(3)).toEqual([
      "Security: Keep the keys encrypted (#9281)",
      "Security: Webhook addresses are encrypted at rest (#9282)",
      "A change with no area (#9300)",
    ]);
    expect(read(4)).toEqual([
      "On-Call: Let POST /api/acknowledge/* through, and set ONEUPTIME_HTTP_HOST (b278bcf)",
    ]);
    expect(read(5)).toEqual(["API: One"]);
    expect(read(6)).toEqual(["API: One"]);
    expect(read(7)).toEqual(["API: One", "Helm: Two"]);
    expect(read(8)).toEqual(["Nested, with no area", "Plain"]);
    expect(read(9)).toEqual([]);
  });

  test("anything that is not notes is none", () => {
    for (const value of [null, undefined, 42, {}, ["## Breaking changes"]]) {
      expect(ReleaseNotesUtil.getBreakingChanges(value)).toEqual([]);
    }
  });

  test(`keeps at most ${MAX_BREAKING_CHANGES_PER_RELEASE} of them, each ${MAX_BREAKING_CHANGE_LENGTH} characters at most`, () => {
    const notes: string = [
      "## ⚠️ Breaking changes",
      "",
      `- **Long:** ${"x".repeat(MAX_BREAKING_CHANGE_LENGTH * 2)}`,
      ...Array.from(
        { length: MAX_BREAKING_CHANGES_PER_RELEASE + 10 },
        (_value: unknown, index: number): string => {
          return `- **Area:** Change ${index}`;
        },
      ),
    ].join("\n");

    const changes: Array<string> = ReleaseNotesUtil.getBreakingChanges(notes);

    expect(changes).toHaveLength(MAX_BREAKING_CHANGES_PER_RELEASE);
    expect(changes[0]).toHaveLength(MAX_BREAKING_CHANGE_LENGTH);
  });
});

/*
 * `npm run update` and the chart read the list the release script wrote
 * with Scripts/Install/BreakingChanges.js, in plain JavaScript: the same
 * rules, so a release's breaking changes read the same in the Admin
 * Dashboard as in a terminal.
 */
describe("the script's reader", () => {
  test("has the same limits", () => {
    expect(script.MAX_BREAKING_CHANGES_PER_RELEASE).toBe(
      MAX_BREAKING_CHANGES_PER_RELEASE,
    );
    expect(script.MAX_BREAKING_CHANGE_LENGTH).toBe(MAX_BREAKING_CHANGE_LENGTH);
  });

  test("reads every real release's notes as this one does", () => {
    for (const notes of NOTES) {
      expect(script.getBreakingChanges(notes.body)).toEqual(
        ReleaseNotesUtil.getBreakingChanges(notes.body),
      );
    }
  });

  test.each(WRITTEN)(
    "reads %s as this one does",
    (_name: string, notes: string) => {
      expect(script.getBreakingChanges(notes)).toEqual(
        ReleaseNotesUtil.getBreakingChanges(notes),
      );
      expect(script.toPlainText(notes)).toBe(
        ReleaseNotesUtil.toPlainText(notes),
      );
    },
  );
});
