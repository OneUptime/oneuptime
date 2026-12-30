import slugify from "Common/Utils/MarkdownSlugify";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { dashboardLabel, isDashboardLabel } from "./DocsDashboardLabels";

/*
 * The incident notes docs against the composer they describe.
 *
 * A note is written in one composer: above the notes on an event's Notes
 * page, and at the top of the feed on its own page, where it opens from the
 * line "Write a private note…" and from "Add Public Note" beside it. What
 * is written is kept as a draft. The docs used to describe the feed's own
 * four-field modal, then the composer in a dialog, and the Notes page's old
 * form (Public Incident Note, Posted At, Create from Template, Generate with
 * AI). These read the labels from the dashboard's source and check every
 * language's page tells the same story.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(REPO_ROOT, "App/FeatureSet/Docs/Content");
const EVENT_NOTES_DIR: string = path.join(
  REPO_ROOT,
  "App/FeatureSet/Dashboard/src/Components/EventNotes",
);

const PAGE: string = "incidents/notes-owners-and-feed.md";

const HEADING: RegExp = /^#{1,6} /;

function readPage(language: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, language, PAGE), "utf8");
}

function readComposerSource(file: string): string {
  return fs.readFileSync(path.join(EVENT_NOTES_DIR, file), "utf8");
}

const LANGUAGES: Array<string> = fs
  .readdirSync(CONTENT_DIR, { withFileTypes: true })
  .filter((entry: fs.Dirent): boolean => {
    return (
      entry.isDirectory() &&
      fs.existsSync(path.join(CONTENT_DIR, entry.name, PAGE))
    );
  })
  .map((entry: fs.Dirent): string => {
    return entry.name;
  })
  .sort();

// The composer's controls, as the source labels them.
const CONTROLS: Array<{ label: string; file: string; source: string }> = [
  {
    label: "Templates",
    file: "NoteTemplateMenu.tsx",
    source: 'tx("Templates")',
  },
  {
    label: "Draft with AI",
    file: "EventNoteComposer.tsx",
    source: 'tx("Draft with AI")',
  },
  { label: "Attach", file: "NoteComposer.tsx", source: 'tx("Attach")' },
  { label: "Posted now", file: "NoteComposer.tsx", source: 'tx("Posted now")' },
  {
    label: "Draft saved",
    file: "NoteComposer.tsx",
    source: 'tx("Draft saved")',
  },
  {
    label: "Discard draft",
    file: "NoteComposer.tsx",
    source: 'tx("Discard draft")',
  },
  {
    label: "Add Public Note",
    file: "useFeedNoteComposer.tsx",
    source: 'translateText("Add Public Note")',
  },
  {
    label: "Write a private note…",
    file: "EventNotesUtil.ts",
    source: 'translationKey("Write a private note…")',
  },
  {
    label: "Notify status page subscribers",
    file: "EventNoteComposer.tsx",
    source: 'translationKey("Notify status page subscribers")',
  },
  {
    label: "Post update",
    file: "EventNotesUtil.ts",
    source: 'translationKey("Post update")',
  },
  {
    label: "Add note",
    file: "EventNotesUtil.ts",
    source: 'translationKey("Add note")',
  },
];

/*
 * The two ways into the feed's composer and the composer's controls a feed
 * bullet names, in English: each language's page names them as its Dashboard
 * draws them.
 */
const PUBLIC_ACTION: string = "Add Public Note";
const PRIVATE_ACTION: string = "Write a private note…";
const PUBLIC_BULLET_LABELS: Array<string> = [
  "Post update",
  "Posted now",
  "Draft with AI",
  "Notify status page subscribers",
  // The link as it reads on screen, beside the checkbox.
  "Preview",
];
const PRIVATE_BULLET_LABELS: Array<string> = ["Add note"];

// What the paragraph about the draft names.
const DRAFT_LABELS: Array<string> = [
  "Draft saved",
  "Close",
  "Discard draft",
  "Attach",
];

// "Dialog" in every language's page: the composer opens in none.
const DIALOG: RegExp =
  /dialog|diálogo|dialoog|finestra|диалог|پنجره|डायलॉग|ダイアログ|대화 상자|对话框|對話方塊/i;

type BoldFunction = (language: string, english: string) => string;

const bold: BoldFunction = (language: string, english: string): string => {
  return `**${dashboardLabel(language, english)}**`;
};

function bulletStartingWith(page: string, label: string): string {
  return (
    page.split("\n").find((line: string): boolean => {
      return line.startsWith(`- ${label}`);
    }) || ""
  );
}

describe("the composer's controls are what the docs call them", () => {
  test.each(CONTROLS)(
    "$label is the composer's own label",
    (control: { label: string; file: string; source: string }) => {
      expect(readComposerSource(control.file)).toContain(control.source);
    },
  );

  test("the labels the feed bullets name are the Dashboard's", () => {
    for (const label of [
      PUBLIC_ACTION,
      PRIVATE_ACTION,
      ...PUBLIC_BULLET_LABELS,
      ...PRIVATE_BULLET_LABELS,
      ...DRAFT_LABELS,
    ]) {
      expect({ label, inDashboard: isDashboardLabel(label) }).toEqual({
        label,
        inDashboard: true,
      });
    }
  });

  test("every language's page is found", () => {
    expect(LANGUAGES).toContain("en");
    expect(LANGUAGES).toContain("fa");
    expect(LANGUAGES.length).toBe(17);
  });
});

describe.each(LANGUAGES)("%s: a note in the feed", (language: string) => {
  const page: string = readPage(language);
  const publicNote: string = bulletStartingWith(
    page,
    bold(language, PUBLIC_ACTION),
  );
  const privateNote: string = bulletStartingWith(
    page,
    bold(language, PRIVATE_ACTION),
  );

  test("Add Public Note is the composer: posted with Post update, backdated from Posted now", () => {
    expect(publicNote).not.toBe("");

    for (const label of PUBLIC_BULLET_LABELS) {
      expect({
        label,
        named: publicNote.includes(bold(language, label)),
      }).toEqual({ label, named: true });
    }

    expect(publicNote).not.toContain("**Preview notification**");
  });

  test("the line for a private note is the composer: posted with Add note", () => {
    expect(privateNote).not.toBe("");

    for (const label of PRIVATE_BULLET_LABELS) {
      expect({
        label,
        named: privateNote.includes(bold(language, label)),
      }).toEqual({ label, named: true });
    }
  });

  test("a started note is kept, and what ends it is named", () => {
    const draft: string =
      page.split("\n").find((line: string): boolean => {
        return line.includes(bold(language, "Draft saved"));
      }) || "";

    expect(draft).toMatch(/^\*\*/);

    for (const label of DRAFT_LABELS) {
      expect({ label, named: draft.includes(bold(language, label)) }).toEqual({
        label,
        named: true,
      });
    }
  });

  test("no longer describes a dialog, nor the feed's old four-field form", () => {
    for (const line of [publicNote, privateNote]) {
      expect(line).not.toMatch(DIALOG);
      expect(line).not.toMatch(
        /four|vier|fire|quatre|cuatro|quattro|quatro|fyra|четыре|चार|4 つ|네 개|四个|四個|چهار/,
      );
    }
  });
});

describe("how long a draft is kept", () => {
  test("is seven days in the source, as the pages say", () => {
    expect(readComposerSource("EventNoteDraftStorage.ts")).toContain(
      "EVENT_NOTE_DRAFT_LIFETIME_IN_MS: number = 7 * 24 * 60 * 60 * 1000;",
    );
    expect(readPage("en")).toContain(
      "by itself seven days after your last change",
    );
  });
});

describe.each(["en", "fa"])(
  "%s: writing a note is described as the composer",
  (language: string) => {
    const page: string = readPage(language);

    test("the public note table lists the composer's controls, with no Posted At or old form fields", () => {
      for (const label of [
        "Templates",
        "Draft with AI",
        "Attach",
        "Posted now",
        "Notify status page subscribers",
      ]) {
        expect(page).toContain(`| ${bold(language, label)}`);
      }

      // The old form's fields, in English and as the Dashboard draws them.
      for (const english of [
        "Posted At",
        "Public Incident Note",
        "Private Incident Note",
        "Create from Template",
        "Generate with AI",
      ]) {
        expect(page).not.toContain(`**${english}**`);
        expect(page).not.toContain(bold(language, english));
      }
    });

    test("says the same composer opens from the feed", () => {
      for (const label of [
        "Add Public Note",
        "Write a private note…",
        "Post update",
      ]) {
        expect(page).toContain(bold(language, label));
      }
    });

    test("every link to a section of this page lands on a heading", () => {
      const slugs: Set<string> = new Set<string>(
        page
          .split("\n")
          .filter((line: string): boolean => {
            return HEADING.test(line);
          })
          .map((line: string): string => {
            return slugify(line.replace(HEADING, ""));
          }),
      );
      const anchors: Array<string> = Array.from(
        page.matchAll(/\]\(#([^)]+)\)/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      expect(anchors.length).toBeGreaterThanOrEqual(3);

      for (const anchor of anchors) {
        expect({ anchor, found: slugs.has(anchor) }).toEqual({
          anchor,
          found: true,
        });
      }
    });
  },
);
