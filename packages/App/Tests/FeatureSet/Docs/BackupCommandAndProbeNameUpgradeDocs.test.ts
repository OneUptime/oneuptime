import {
  flattened,
  sectionAtEnglishPlace,
  upgradingPage,
} from "./UpgradingDocsNotes";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { slugifyMarkdownHeading } from "Common/Utils/MarkdownSlugify";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the upgrade guide asks for since 19.0.0, when the server and the probe
 * left Node.js, held in every docs language:
 *
 *   - the command with which backup jobs and Velero's hook report to
 *     OneUptime is another (#18753). No other page names the old one, so
 *     nobody copies a command the image no longer has;
 *   - the checks of Website and API monitors go by another name (#18788),
 *     and those monitors' pages say which, so a filter can let them in;
 *   - going back to a release before 19.0.0 leaves two more things behind
 *     (#18788).
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const OLD_SCRIPT: string = "scripts/backup-check-in.js";
const NEW_COMMAND: string = "`oneuptime backup-check-in`";
const PROBE_NAME: string = "`OneUptime-Probe/<version>`";
const HEADING: RegExp = /^#{2,6} /;

// The numbered items of "What you need to do for 19", each on one line.
function whatToDoFor19(language: string): Array<string> {
  return sectionAtEnglishPlace(language, "What you need to do for 19")
    .split(/\n(?=\d+\. \*\*)/)
    .slice(1)
    .map(flattened);
}

function page(language: string, name: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language, `${name}.md`),
    "utf8",
  );
}

function headings(language: string, name: string): Array<string> {
  return page(language, name)
    .split("\n")
    .filter((line: string): boolean => {
      return HEADING.test(line);
    });
}

// The link to a language's own "Tell OneUptime about your backups".
function backupsLink(language: string): string {
  const at: number = headings("en", "installation/kubernetes").indexOf(
    "### Tell OneUptime about your backups",
  );
  const heading: string =
    headings(language, "installation/kubernetes")[at] || "";

  return `(/docs/installation/kubernetes#${slugifyMarkdownHeading(
    heading.replace(/^#+ /, ""),
  )})`;
}

describe("the upgrade guide on the changes of 19.0.0", () => {
  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s names the command that backup jobs and Velero's hook need now",
    (language: string) => {
      const note: string = whatToDoFor19(language)[3] || "";

      expect(note.startsWith("4. **")).toBe(true);

      for (const said of [
        `\`node ${OLD_SCRIPT}\``,
        NEW_COMMAND,
        `\`/usr/src/app/${OLD_SCRIPT}\``,
        "`/usr/local/bin/oneuptime`",
        "`backup-check-in`",
        '`exec: "node": executable file not found in $PATH`',
        backupsLink(language),
      ]) {
        expect({ said, isThere: note.includes(said) }).toEqual({
          said,
          isThere: true,
        });
      }

      // The page the note links to shows the new command, and only that one.
      const kubernetes: string = page(language, "installation/kubernetes");

      expect(kubernetes).toContain("-- oneuptime backup-check-in succeeded");
      expect(kubernetes).not.toContain(OLD_SCRIPT);
    },
  );

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s names what the checks of Website and API monitors go by now",
    (language: string) => {
      const note: string = whatToDoFor19(language)[4] || "";

      expect(note.startsWith("5. **")).toBe(true);
      expect(note).toContain(PROBE_NAME);
      expect(note).toContain("`axios/<version>`");

      for (const monitor of ["website-monitor", "api-monitor"]) {
        expect({
          monitor,
          times: page(language, `monitor/${monitor}`).split(PROBE_NAME).length,
        }).toEqual({ monitor, times: 3 });
      }
    },
  );

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s says what going back to a release before 19.0.0 leaves behind",
    (language: string) => {
      const items: Array<string> = sectionAtEnglishPlace(
        language,
        "Going back to a release before 19.0.0",
      )
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("- **");
        });

      expect(items).toHaveLength(8);
      expect(items[5]).toContain("`telemetry-wal`");
      // The settings that only PostgreSQL holds now (#18722), followed by call-stack deduplication on profiles.
      expect(items[6]).not.toContain("`telemetry-wal`");
      expect(items[7]).not.toContain("`telemetry-wal`");
    },
  );

  it("no page but the upgrade guide names the script the image no longer has", () => {
    const named: Array<string> = (
      fs.readdirSync(CONTENT_DIR, {
        recursive: true,
        encoding: "utf8",
      }) as Array<string>
    ).filter((file: string): boolean => {
      return (
        file.endsWith(".md") &&
        fs
          .readFileSync(path.join(CONTENT_DIR, file), "utf8")
          .includes(OLD_SCRIPT)
      );
    });

    expect(named.sort()).toEqual(
      SUPPORTED_DOCS_LANGUAGE_CODES.map((language: string): string => {
        return `${language}/installation/upgrading.md`;
      }).sort(),
    );
    expect(upgradingPage("en").split(OLD_SCRIPT)).toHaveLength(3);
  });
});

describe("the notes are true to the code", () => {
  it("the probe sends the name the pages say", () => {
    expect(
      fs.readFileSync(
        path.join(
          REPO_ROOT,
          "rust/crates/ou-probe/src/monitors/website_api.rs",
        ),
        "utf8",
      ),
    ).toContain(
      'pub const PROBE_USER_AGENT: &str = concat!("OneUptime-Probe/", env!("CARGO_PKG_VERSION"));',
    );
  });

  it("the Helm chart's notes ask for the same command", () => {
    const notes: string = flattened(
      fs.readFileSync(
        path.join(
          REPO_ROOT,
          "HelmChart/Public/oneuptime/docs/upgrade-notes.md",
        ),
        "utf8",
      ),
    );

    expect(notes).toContain(
      `change \`node ${OLD_SCRIPT}\` to ${NEW_COMMAND} in them right after the upgrade`,
    );
  });
});
