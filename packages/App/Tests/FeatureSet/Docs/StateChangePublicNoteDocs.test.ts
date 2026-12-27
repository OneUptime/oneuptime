import { drawnActionLabel } from "./DocsDashboardLabels";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A state change posted with a public note tells status page subscribers
 * once: the note is the message, and the change is recorded as sent by it
 * (StateChangeSubscriberNotification). The guides say so for both events -
 * Subscribers & Announcements for scheduled maintenance, Incident States &
 * Severities for incidents - in English and in Persian, whose pages these
 * checks were first written for. Markdown is not compiled, so this reads
 * the code the guides quote (the dialog's labels, the status badge's words,
 * the API route and the misc data key) and checks the guides still say it.
 *
 * A guide names the dialog as its language's Dashboard draws it, Persian
 * included (StatusPageDocsTranslations, IncidentDocsTranslations, #7100).
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(REPO_ROOT, "App/FeatureSet/Docs/Content");

const SUBSCRIBERS_PAGE: string = "status-pages/subscribers.md";
const STATES_PAGE: string = "incidents/states-and-severities.md";

const LANGUAGES: Array<string> = ["en", "fa"];

// The section each guide tells it in, by its heading in each language.
const SCHEDULED_MAINTENANCE_SECTION: Record<string, string> = {
  en: "### Maintenance events",
  fa: "### رویدادهای تعمیر و نگهداری",
};

const INCIDENT_SECTION: Record<string, string> = {
  en: "## Telling status page subscribers about a state change",
  fa: "## گفتن تغییر وضعیت به مشترکان صفحه وضعیت",
};

// What each guide says about when the note is posted.
const NOTE_POSTED_ONCE_THE_CHANGE_IS_SAVED: Record<string, string> = {
  en: "The note is posted once the state change is saved: it follows the change in the event's feed and in Slack and Microsoft Teams, and a state change that is not saved posts no note and tells nobody.",
  fa: "یادداشت پس از ذخیره شدن تغییر وضعیت منتشر می‌شود: در فید رویداد و در Slack و Microsoft Teams پس از آن تغییر می‌آید، و تغییر وضعیتی که ذخیره نشود هیچ یادداشتی منتشر نمی‌کند و به کسی خبر نمی‌دهد.",
};

const LIFECYCLE_HOOKS_SOURCE: string = fs.readFileSync(
  path.join(
    REPO_ROOT,
    "../rust/crates/ou-domain-incidents/src/hooks/lifecycle/mod.rs",
  ),
  "utf8",
);
const PUBLIC_NOTE_KEY_MATCH: RegExpMatchArray | null =
  LIFECYCLE_HOOKS_SOURCE.match(/public_note:\s*read_non_empty\("([^"]+)"\)/);
const PUBLIC_NOTE_KEY: string = PUBLIC_NOTE_KEY_MATCH?.[1] || "";
const NOTE_KEY_IN_THE_API: string = `"miscDataProps": {"${PUBLIC_NOTE_KEY}": "..."}`;

// The dialog's labels, in bold, as a guide in this language names them.
function dialogLabels(language: string): Array<string> {
  return ["Public Note", "Notify Status Page Subscribers", "Change State"].map(
    (english: string): string => {
      return `**${drawnActionLabel(language, english)}**`;
    },
  );
}

function readRepoFile(relative: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
}

function readGuide(language: string, page: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, language, page), "utf8");
}

// A section, from its heading to the next heading of the same level or above.
function sectionOf(markdown: string, heading: string): string {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.indexOf(heading);

  expect(`${heading}: ${start >= 0}`).toBe(`${heading}: true`);

  const level: number = heading.indexOf(" ");
  const section: Array<string> = [];

  for (const line of lines.slice(start + 1)) {
    const match: RegExpMatchArray | null = line.match(/^(#{1,6}) /);

    if (match && match[1]!.length <= level) {
      break;
    }

    section.push(line);
  }

  return section.join("\n");
}

describe("the code the guides quote", () => {
  test("the state change dialog has the note and the box the guides name", () => {
    const fields: string = readRepoFile(
      "App/FeatureSet/Dashboard/src/Components/EventView/StateChangeFormFields.ts",
    );

    expect(fields).toContain('translationKey("Add a public note")');
    expect(fields).toContain('translationKey("Public Note")');
    expect(fields).toContain('"shouldStatusPageSubscribersBeNotified"');
  });

  test("a change sent by its note reads as sent", () => {
    const badge: string = readRepoFile(
      "App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationStatus.tsx",
    );

    expect(badge).toMatch(
      /status === StatusPageSubscriberNotificationStatus\.Success\) \{\s*return \{[^}]*text: "Notifications Sent"/,
    );
  });

  test("the API route the guides give is the scheduled maintenance state timeline's", () => {
    expect(
      readRepoFile(
        "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline.ts",
      ),
    ).toContain(
      '@CrudApiEndpoint(new Route("/scheduled-maintenance-state-timeline"))',
    );
  });

  test("the note travels under the key the dashboard sends", () => {
    expect(PUBLIC_NOTE_KEY).toBe("publicNote");
    expect(
      readRepoFile("App/FeatureSet/Dashboard/src/Utils/BulkStateChange.ts"),
    ).toContain(`? "${PUBLIC_NOTE_KEY}"`);
  });
});

describe.each(LANGUAGES)("the %s guides", (language: string) => {
  test("scheduled maintenance: the note sent with a state change is the one message", () => {
    const section: string = sectionOf(
      readGuide(language, SUBSCRIBERS_PAGE),
      SCHEDULED_MAINTENANCE_SECTION[language]!,
    );

    for (const label of dialogLabels(language)) {
      expect(section).toContain(label);
    }

    expect(section).toContain(NOTE_KEY_IN_THE_API);
    expect(section).toContain(
      "`POST /api/scheduled-maintenance-state-timeline`",
    );
    expect(section).toContain("`shouldStatusPageSubscribersBeNotified`");
  });

  test("scheduled maintenance: the note is posted once the change is saved, and a change that is not saved posts none", () => {
    const section: string = sectionOf(
      readGuide(language, SUBSCRIBERS_PAGE),
      SCHEDULED_MAINTENANCE_SECTION[language]!,
    );

    expect(section).toContain(NOTE_POSTED_ONCE_THE_CHANGE_IS_SAVED[language]!);
  });

  test("incidents: the note sent with a state change is the one message too", () => {
    const section: string = sectionOf(
      readGuide(language, STATES_PAGE),
      INCIDENT_SECTION[language]!,
    );

    for (const label of dialogLabels(language)) {
      expect(section).toContain(label);
    }
  });
});

describe("what the English guides promise", () => {
  const scheduledMaintenance: string = sectionOf(
    readGuide("en", SUBSCRIBERS_PAGE),
    SCHEDULED_MAINTENANCE_SECTION["en"]!,
  );
  const incidents: string = sectionOf(
    readGuide("en", STATES_PAGE),
    INCIDENT_SECTION["en"]!,
  );

  test("one message, not two, on every channel", () => {
    expect(scheduledMaintenance).toContain(
      "subscribers get the note, on every channel, instead of a separate state change message: one message, not two.",
    );
    expect(incidents).toContain(
      "The note itself is what reaches subscribers, so they get one message instead of two.",
    );
  });

  test("the state change reads as sent, and says the note carried it", () => {
    expect(scheduledMaintenance).toContain(
      "The state change shows **Notifications Sent**, and its status message says the note carried it.",
    );
    expect(incidents).toContain("its status message says the note carried it");
  });

  test("a note with no text in it is not posted, and the state change tells subscribers itself", () => {
    expect(scheduledMaintenance).toContain(
      "A note with nothing but spaces in it is not posted, and subscribers get the state change message.",
    );
    expect(incidents).toContain(
      "A note with nothing but spaces in it is not posted, and the row is queued as usual.",
    );
  });

  test("with the box off, nobody is told", () => {
    expect(scheduledMaintenance).toContain(
      "With the box off, neither the state change nor its note tells anyone.",
    );
  });

  test("through the API, the flag decides for both, and left out the change notifies and its note does not", () => {
    expect(scheduledMaintenance).toContain(
      "`shouldStatusPageSubscribersBeNotified` decides for both (left out, the state change notifies and its note does not).",
    );
  });

  test("each guide points at the other event, which works the same way", () => {
    expect(scheduledMaintenance).toContain(
      "Incidents work the same way; see [Incident States & Severities](/docs/incidents/states-and-severities#telling-status-page-subscribers-about-a-state-change).",
    );
    expect(incidents).toContain(
      "Scheduled maintenance state changes work the same way.",
    );
  });

  test("no guide still says the change is told by the note whether or not the box is on", () => {
    expect(incidents).not.toContain(
      "If you write a **Public Note** in the state-change modal (under **Add a public note**), the timeline row is marked as already notified rather than queued.",
    );
  });
});
