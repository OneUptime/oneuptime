import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
  ALERT_FEED_EVENTS_ON_CREATED_CARD,
  INCIDENT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
  INCIDENT_FEED_EVENTS_ON_CREATED_CARD,
  SCHEDULED_MAINTENANCE_FEED_EVENTS_ON_CREATED_CARD,
} from "Common/Server/Utils/Workspace/WorkspaceCreatedCardEvents";
import { IncidentFeedEventType } from "Common/Models/DatabaseModels/IncidentFeed";
import { WorkspaceLiveMessageAnnouncementRecordType } from "Common/Types/Workspace/WorkspaceLiveMessageKey";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the Slack and Microsoft Teams pages say of a record's first message
 * (#13787), against the code that makes it so.
 *
 * The message that announces an incident, an alert, an episode or a
 * maintenance event says who is on it, is edited when that
 * changes, and the messages that once followed it in the same second -
 * declared from an alert, an owner added, a role taken - are not posted to
 * a channel whose card says them. Markdown is not compiled: these tests
 * notice when the page and the code part ways, and when a translation no
 * longer has the paragraph where the English page has it.
 */

const CONTENT: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

interface Page {
  file: string;
  opening: string;
  oneOf: string;
}

const PAGES: Array<Page> = [
  {
    file: "workspace-connections/slack.md",
    opening:
      "The message that announces an incident, an alert, an episode or a maintenance event also says who is on it",
    oneOf: "is one message in its channel",
  },
  {
    file: "workspace-connections/microsoft-teams.md",
    opening:
      "The card that announces an incident, an alert, an episode or a maintenance event also says who is on it",
    oneOf: "is one card in its channel or chat",
  },
];

function linesOf(language: string, file: string): Array<string> {
  return fs
    .readFileSync(path.join(CONTENT, language, file), "utf8")
    .split("\n");
}

function paragraphOf(
  page: Page,
  language: string = "en",
): {
  index: number;
  text: string;
} {
  const lines: Array<string> = linesOf(language, page.file);
  const index: number = lines.findIndex((line: string): boolean => {
    return line.startsWith(page.opening);
  });

  return { index: index, text: index >= 0 ? lines[index]! : "" };
}

describe.each(PAGES)("$file", (page: Page) => {
  test("says what the first message says, that it is kept current, and what is not posted again", () => {
    const text: string = paragraphOf(page).text;

    expect(text).not.toBe("");

    for (const said of [
      "who owns it",
      "who holds which incident role",
      "the alerts linked to it",
      "the alert incident rule that declared it",
      "It is edited when one of them changes.",
      page.oneOf,
      "not one each for the alert, the owners and the role",
      "A role, an owner or an alert that comes later is posted as an update.",
      "The record's feed in OneUptime keeps an entry for each.",
    ]) {
      expect(text).toContain(said);
    }
  });

  test("follows the paragraph on a record's first state, which it adds to", () => {
    const lines: Array<string> = linesOf("en", page.file);
    const index: number = paragraphOf(page).index;

    expect(lines[index - 1]).toBe("");
    expect(lines[index - 2]).toMatch(
      /^(A channel stays readable|Channels and chats stay readable): each event is posted once, and a record's first state is in the/,
    );
  });

  test.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )("%s has it at the same line, in its own words", (language: string) => {
    const english: { index: number; text: string } = paragraphOf(page);
    const translated: Array<string> = linesOf(language, page.file);
    const paragraph: string = translated[english.index] || "";

    expect(translated.length).toBe(linesOf("en", page.file).length);
    expect(translated[english.index - 1]).toBe("");
    expect(translated[english.index + 1]).toBe("");
    // Translated, as every docs paragraph is; the role's name and OneUptime stay as written.
    expect(paragraph).not.toBe(english.text);
    expect(paragraph).toContain("Incident Commander");
    expect(paragraph).toContain("OneUptime");
  });
});

describe("incidents/linked-alerts.md", () => {
  const FILE: string = "incidents/linked-alerts.md";
  const SENTENCE: string =
    'A channel whose first message about the incident lists the alerts already is not sent the "Declared from" message.';

  test("says the one Declared from message is not sent where the first message lists the alerts", () => {
    const lines: Array<string> = linesOf("en", FILE);
    const index: number = lines.findIndex((line: string): boolean => {
      return line.includes(SENTENCE);
    });

    expect(index).toBeGreaterThanOrEqual(0);
    expect(lines[index]).toContain(
      "That is the one message posted to Slack and Microsoft Teams",
    );
  });

  test.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )("%s has the sentence on the same line", (language: string) => {
    const index: number = linesOf("en", FILE).findIndex(
      (line: string): boolean => {
        return line.includes(SENTENCE);
      },
    );

    expect(linesOf(language, FILE)[index]).toContain(SENTENCE);
  });
});

describe("the code the pages describe", () => {
  test("the records whose first message is a card: an incident, an alert, both kinds of episode and a scheduled maintenance event", () => {
    expect(
      Object.values(WorkspaceLiveMessageAnnouncementRecordType).sort(),
    ).toEqual(
      [
        WorkspaceLiveMessageAnnouncementRecordType.Incident,
        WorkspaceLiveMessageAnnouncementRecordType.Alert,
        WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
      ].sort(),
    );
  });

  test("each of their cards is edited when an owner is added or removed", () => {
    for (const events of [
      INCIDENT_FEED_EVENTS_ON_CREATED_CARD,
      ALERT_FEED_EVENTS_ON_CREATED_CARD,
      INCIDENT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
      ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
      SCHEDULED_MAINTENANCE_FEED_EVENTS_ON_CREATED_CARD,
    ] as Array<ReadonlySet<string>>) {
      for (const owner of [
        "OwnerUserAdded",
        "OwnerUserRemoved",
        "OwnerTeamAdded",
        "OwnerTeamRemoved",
      ]) {
        expect(events.has(owner)).toBe(true);
      }
    }
  });

  test("an incident's, when a role or a linked alert changes too", () => {
    for (const eventType of [
      IncidentFeedEventType.IncidentMemberAdded,
      IncidentFeedEventType.IncidentMemberRemoved,
      IncidentFeedEventType.AlertLinked,
      IncidentFeedEventType.AlertUnlinked,
    ]) {
      expect(INCIDENT_FEED_EVENTS_ON_CREATED_CARD.has(eventType)).toBe(true);
    }
  });
});
