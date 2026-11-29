import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { anchorsOf, DocsPageLink, parseDocsLink } from "./DocsContentSupport";
import {
  flattened,
  otherChangesItemAtEnglishPlace,
  otherChangesItems,
} from "./UpgradingDocsNotes";
import {
  SHOWN_IMAGE_SOURCES,
  ShownImageSource,
} from "Common/Server/Infrastructure/Postgres/SchemaMigrations/1809187821479-BackfillShownImages";
import ShownImagesMissedDuringUpgrade, {
  SAVED_SINCE,
} from "Common/Server/Utils/File/ShownImagesMissedDuringUpgrade";
import { SETTLE_PERIOD_MS } from "Common/Server/Utils/PresentedKey/PresentedKeysAtRest";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The upgrade notes that say who a private image pasted into a record opens
 * for (#11478, 18.1.0), and that from the release after 18.1.0 an image a
 * server of the release before saved while the upgrade rolled out opens for
 * the record's readers a day later (#11554) - held to the code that makes
 * them true.
 *
 * The notes (installation/upgrading, "Other changes in 18") come last, after
 * the note on a code repository's commands and Runner, and every translation
 * carries them in the English notes' places, with 18.1.0 as English writes
 * it and the link to who sees a note's images on its own page. What the
 * second claims is what ShownImages:RecordMissedDuringUpgrade does:
 *
 *   - "a day" is SETTLE_PERIOD_MS, and it counts from the Workers' first
 *     start: the job runs on the Workers, at their startup too;
 *   - "every record saved since shortly before 18.1.0" is SAVED_SINCE, in
 *     the week before ShownImage was first recorded;
 *   - "each kind of record once" is the backfill's list, a table once.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

const MAJOR: number = 18;

const PREVIOUS_LEAD: string =
  "**Only those who may write a runbook's steps that run set a code repository's commands or pick its Runner";
const RULE_LEAD: string =
  "**A private image pasted into a record opens only for the person who added it and the people who may read a record that shows it.**";
const ROLLOUT_LEAD: string =
  "**From the release after 18.1.0, an image pasted while the upgrade rolls out opens for the people who may read its record a day later.**";

const NOTES_PAGE: string = "incidents/notes-owners-and-feed";

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

// The English notes of 18, flattened.
const englishNotes: () => Array<string> = (): Array<string> => {
  return otherChangesItems("en", MAJOR).map(flattened);
};

const leadOf: (lead: string) => string = (lead: string): string => {
  return lead.replace(/^\*\*/, "").replace(/\*\*$/, "");
};

const source: (relativePath: string) => string = (
  relativePath: string,
): string => {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
};

describe("the upgrade notes on private images in records", () => {
  it("are the last two of 18's other changes, after the note on a code repository's commands, each once", () => {
    const notes: Array<string> = englishNotes();
    const rule: number = notes.findIndex((note: string): boolean => {
      return note.startsWith(`- ${RULE_LEAD}`);
    });

    expect(rule).toBeGreaterThan(0);
    expect(notes[rule - 1]!.startsWith(`- ${PREVIOUS_LEAD}`)).toBe(true);
    expect(notes[rule + 1]!.startsWith(`- ${ROLLOUT_LEAD}`)).toBe(true);
    expect(notes).toHaveLength(rule + 2);

    for (const lead of [RULE_LEAD, ROLLOUT_LEAD]) {
      expect(
        notes.filter((note: string): boolean => {
          return note.includes(lead);
        }),
      ).toHaveLength(1);
    }
  });

  it("say who a private image opens for, and send the reader to who sees a note's images", () => {
    const rule: string = englishNotes().find((note: string): boolean => {
      return note.startsWith(`- ${RULE_LEAD}`);
    })!;

    expect(rule).toContain(
      "a member whose role reads only monitors no longer opens an incident's screenshot from its address",
    );
    expect(rule).toContain(
      "An image no record shows any more, edited out or its record deleted, opens only for the person who added it.",
    );
    expect(rule).toContain(
      "[Attachments on notes](/docs/incidents/notes-owners-and-feed#attachments-on-notes)",
    );
    expect(anchorsOf("en", NOTES_PAGE).has("attachments-on-notes")).toBe(true);
  });

  it("say what the job waits for, what it reads, and that nothing needs doing", () => {
    const rollout: string = englishNotes().find((note: string): boolean => {
      return note.startsWith(`- ${ROLLOUT_LEAD}`);
    })!;

    expect(rollout).toContain(
      "a day after its Workers first start, Workers read again every record saved since shortly before 18.1.0, each kind of record once, and record the images each shows.",
    );
    expect(rollout).toContain(
      "including what a server of the release before saved while an earlier upgrade to 18.1.0 rolled out",
    );
    expect(rollout).toContain(
      "Nothing needs doing, but replace every server of the release before within that day",
    );
    expect(rollout).toContain(
      "on 18.1.0, until someone saves the record again",
    );
  });

  it("hold to the job: a day's wait, from the Workers' first start", () => {
    expect(SETTLE_PERIOD_MS).toBe(24 * 60 * 60 * 1000);

    const job: string = source(
      "packages/App/FeatureSet/Workers/Jobs/ShownImages/RecordMissedDuringUpgrade.ts",
    );

    expect(job).toContain("runOnStartup: true");
    expect(job).toContain("ShownImagesMissedDuringUpgrade.run(");
    expect(source("packages/App/FeatureSet/Workers/Index.ts")).toMatch(
      /^import "\.\/Jobs\/ShownImages\/RecordMissedDuringUpgrade";$/m,
    );
  });

  it("hold to the job: the records saved since shortly before 18.1.0, each kind once", () => {
    // #11528, which first recorded ShownImage, merged on 2026-11-28; 18.1.0 was cut with it.
    const firstRecordedAt: number = new Date(
      "2026-11-28T14:52:15.000Z",
    ).getTime();
    const weekInMs: number = 7 * 24 * 60 * 60 * 1000;

    expect(SAVED_SINCE.getTime()).toBeLessThan(firstRecordedAt);
    expect(firstRecordedAt - SAVED_SINCE.getTime()).toBeLessThanOrEqual(
      weekInMs + 24 * 60 * 60 * 1000,
    );

    const tables: Array<string> =
      ShownImagesMissedDuringUpgrade.getSources().map(
        (shownImageSource: ShownImageSource): string => {
          return shownImageSource.table;
        },
      );

    expect(tables).toEqual(
      SHOWN_IMAGE_SOURCES.map((shownImageSource: ShownImageSource): string => {
        return shownImageSource.table;
      }),
    );
    expect(new Set(tables).size).toBe(tables.length);
  });

  describe.each(TRANSLATIONS)("in %s", (language: string) => {
    it("are in the English notes' places, with 18.1.0 as English writes it", () => {
      const rule: string = otherChangesItemAtEnglishPlace(
        language,
        leadOf(RULE_LEAD),
        MAJOR,
      );
      const rollout: string = otherChangesItemAtEnglishPlace(
        language,
        leadOf(ROLLOUT_LEAD),
        MAJOR,
      );

      expect(otherChangesItems(language, MAJOR)).toHaveLength(
        otherChangesItems("en", MAJOR).length,
      );

      for (const [note, english] of [
        [rule, RULE_LEAD],
        [rollout, ROLLOUT_LEAD],
      ] as Array<[string, string]>) {
        // Translated: not the English note, and its lead not the English one.
        expect(note).not.toContain(english);
        expect(note.startsWith("- **")).toBe(true);

        expect((note.match(/18\.1\.0/g) || []).length).toBe(
          (
            otherChangesItemAtEnglishPlace("en", leadOf(english), MAJOR).match(
              /18\.1\.0/g,
            ) || []
          ).length,
        );
      }
    });

    it("link to who sees a note's images, on its own page", () => {
      const rule: string = otherChangesItemAtEnglishPlace(
        language,
        leadOf(RULE_LEAD),
        MAJOR,
      );
      const targets: Array<string> = Array.from(
        rule.matchAll(/\]\(([^)]+)\)/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1]!;
      });

      expect(targets).toHaveLength(1);

      const link: DocsPageLink | null = parseDocsLink(targets[0]!);

      expect(link).not.toBeNull();
      expect(link!.page).toBe(NOTES_PAGE);
      expect(link!.anchor).toBeTruthy();
      expect(anchorsOf(language, NOTES_PAGE).has(link!.anchor!)).toBe(true);
    });
  });
});
