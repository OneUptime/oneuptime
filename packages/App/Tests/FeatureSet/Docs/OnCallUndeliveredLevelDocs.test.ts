import OnCallDutyExecutionLogTimelineStatus from "Common/Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  isOnCallLevelNotDelivered,
  ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE,
  OnCallLevelPage,
} from "Common/Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import UserNotificationExecutionStatus from "Common/Types/UserNotification/UserNotificationExecutionStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import {
  TRANSLATED_LANGUAGES,
  localizedDocsLink,
  readPage,
} from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { readCommonSource, readDashboardSource } from "./DocsDashboardMenus";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A LEVEL NONE OF WHOSE PAGES WAS DELIVERED IS PASSED AT ONCE, AND THE DOCS
 * SAY SO (#12945).
 *
 * When the carrier, the push service or the mail service reports every
 * page a level sent undelivered - an email that bounced counts once the
 * server's own mail service reports it (#13086), and one sent through a
 * project's own SMTP server never is - and its people have nothing left to
 * send, the policy pages
 * the next level at once rather than wait out the level's wait
 * (OnCallUndeliveredLevel). The escalation rules page says when it does,
 * and when the level still waits; the on-call policies page names the
 * timeline's line and answers why the next level was paged at once.
 *
 * These hold the English sentences to the engine and the Dashboard source,
 * and every translation to its English line.
 */

const ESCALATION_RULES: string = "on-call/escalation-rules";
const POLICIES: string = "on-call/policies";

const EMPTY_LEVEL_PARAGRAPH_START: string =
  "A level that has nobody to page when it is reached is passed at once:";

const NOT_DELIVERED_PARAGRAPH: string =
  "A level none of whose pages was delivered is passed at once too. When the carrier, the push service or the mail service reports that every page a level sent failed (an SMS undelivered, a call that failed, a push notification the phone never got, an email that bounced) and the people it paged have nothing left to send, the next level is paged straight away, without waiting out the level's wait. The incident's or alert's feed says so. The level waits as before when any of its pages may still reach somebody:";

// Where the server's mail service is set up to report bounces (#13086).
const BOUNCES_TARGET: string =
  "/docs/emails/email-providers#read-bounces-and-spam-complaints";

const STILL_WAITS: Array<string> = [
  "- a page not reported yet, or still being sent;",
  `- an email the mail server accepted, unless the server's own mail service reports that it bounced, which it does once it is set up to: see [Read bounces and spam complaints](${BOUNCES_TARGET}). An email sent through a project's own SMTP server is never reported on, so it counts as delivered;`,
  "- a call that rang but was not answered: it reached the phone;",
  "- a person whose rules still have something to send, such as a call after 5 minutes, or a notification that repeats until acknowledged.",
];

const LAST_LEVEL_PARAGRAPH: string =
  "A page sent again after a failure is not failed until its last try fails. The last level of the policy always waits out its wait before the policy starts again or stops, so a phone that is off is not paged again within a minute. Paging stops as usual once the incident or alert is acknowledged or resolved.";

const TIMELINE_LABEL: string = "No page at this level was delivered";

const TIMELINE_SENTENCE: string = `So does a level none of whose pages was delivered, which shows **${TIMELINE_LABEL}**.`;

const TROUBLESHOOTING_TITLE: string =
  ":::details The next level was paged at once, without waiting";

const LEVELS_TARGET: string =
  "/docs/on-call/escalation-rules#how-the-levels-page-people";

const LEVELS_LINK: string = `(${LEVELS_TARGET})`;

const EMAIL_EVENT_RECORDER: string =
  "FeatureSet/Notification/Services/EmailEvents/EmailEventRecorder.ts";
const MAIL_SERVICE: string = "FeatureSet/Notification/Services/MailService.ts";

function lines(language: string, page: string): Array<string> {
  return readPage(language, page).split("\n");
}

// A source file of the App package, its whitespace collapsed, as the Common reader gives it.
function readAppSource(file: string): string {
  return fs
    .readFileSync(path.resolve(__dirname, "../../..", file), "utf8")
    .replace(/\s+/g, " ");
}

// One person's page at a level: done, not answered, its line saying it went out.
function page(
  notifications: Array<{ status: UserNotificationStatus }>,
  status: UserNotificationExecutionStatus = UserNotificationExecutionStatus.Completed,
): OnCallLevelPage {
  return {
    status: status,
    lineStatus: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    notifications: notifications,
  };
}

const UNDELIVERED: { status: UserNotificationStatus } = {
  status: UserNotificationStatus.Error,
};

describe("the engine the pages describe", () => {
  it("moves on from a level none of whose pages was delivered, and its line on the timeline says so", () => {
    expect(isOnCallLevelNotDelivered([page([UNDELIVERED])])).toBe(true);
    expect(ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE).toContain(
      "moved on at once",
    );
    expect(readCommonSource("Server/Utils/OnCall/OnCallFeedText.ts")).toContain(
      "isOnCallLevelNotDeliveredMessage(input.statusMessage)",
    );
  });

  it("waits as before for each page the list says may still reach somebody", () => {
    // Not reported yet, or still being sent; an email the mail server took is Sent until it is reported bounced.
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED]),
        page([{ status: UserNotificationStatus.Sent }]),
      ]),
    ).toBe(false);
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.Sending }]),
      ]),
    ).toBe(false);
    // A call that rang out.
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.NotAnswered }]),
      ]),
    ).toBe(false);
    // Their rules still have something to send.
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED], UserNotificationExecutionStatus.Executing),
      ]),
    ).toBe(false);
  });

  it("counts an email the server's own mail service reports bounced as not delivered, and only that one (#13086)", () => {
    // The bounce is written onto the page's notification as an Error, as a carrier's report is.
    expect(isOnCallLevelNotDelivered([page([UNDELIVERED, UNDELIVERED])])).toBe(
      true,
    );
    expect(readAppSource(EMAIL_EVENT_RECORDER)).toContain(
      "status: UserNotificationStatus.Error, statusMessage: EmailEventRecorder.getPageBounceMessage(event),",
    );
    // Only the server's own mail service's emails keep the id its events name them by.
    expect(readAppSource(MAIL_SERVICE)).toContain(
      "providerMessageId: providerConfig === NotificationProviderConfig.Global ? providerMessageId : null,",
    );
  });

  it("lets the last level wait out its wait", () => {
    expect(
      readCommonSource("Server/Utils/OnCall/OnCallUndeliveredLevel.ts"),
    ).toContain(
      "getOnCallRunLaterLevels({ run: run, levels: levels }).length === 0",
    );
  });
});

describe("the English escalation rules page", () => {
  const page: Array<string> = lines("en", ESCALATION_RULES);

  it("says a level none of whose pages was delivered is passed at once, right after the empty level, in a paragraph of its own", () => {
    const index: number = page.indexOf(NOT_DELIVERED_PARAGRAPH);

    expect(index).toBeGreaterThan(0);
    expect(page[index - 1]).toBe("");
    expect(page[index + 1]).toBe("");
    expect(page[index - 2]!.startsWith(EMPTY_LEVEL_PARAGRAPH_START)).toBe(true);

    const heading: string | undefined = page
      .slice(0, index)
      .reverse()
      .find((line: string): boolean => {
        return line.startsWith("## ");
      });

    expect(heading).toBe("## How the levels page people");
  });

  it("lists when the level still waits, then says the last level waits out its wait", () => {
    const index: number = page.indexOf(NOT_DELIVERED_PARAGRAPH);

    expect(page.slice(index + 2, index + 2 + STILL_WAITS.length)).toEqual(
      STILL_WAITS,
    );
    expect(page[index + 2 + STILL_WAITS.length]).toBe("");
    expect(page[index + 3 + STILL_WAITS.length]).toBe(LAST_LEVEL_PARAGRAPH);
    expect(page[index + 4 + STILL_WAITS.length]).toBe("");
  });
});

describe("the English on-call policies page", () => {
  const page: Array<string> = lines("en", POLICIES);

  it("names the timeline's line, as the timeline draws it, right after Moved on at once", () => {
    const line: string | undefined = page.find((each: string): boolean => {
      return each.includes(TIMELINE_SENTENCE);
    });

    expect(line).toContain(
      `**Moved on at once** under it: the policy did not wait for it. ${TIMELINE_SENTENCE}`,
    );

    const timeline: string = readDashboardSource(
      "Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTimelineTable.tsx",
    );

    expect(timeline).toContain("export const LEVEL_NOT_DELIVERED_LABEL");
    expect(timeline).toContain(`"${TIMELINE_LABEL}"`);
  });

  it("answers why the next level was paged at once, under Troubleshooting, and where to see how each page failed", () => {
    const index: number = page.indexOf(TROUBLESHOOTING_TITLE);

    expect(index).toBeGreaterThan(page.indexOf("## Troubleshooting"));
    expect(page[index + 2]).toBe("");
    expect(page[index + 3]).toContain("reported undelivered");
    expect(page[index + 3]).toContain("**Who Was Told**");
    expect(page[index + 3]).toContain(LEVELS_LINK);
    expect(page[index + 4]).toBe(":::");
    expect(
      readDashboardSource("Components/WhoWasTold/WhoWasToldCopy.ts"),
    ).toContain('translationKey("Who Was Told")');
  });
});

describe.each(TRANSLATED_LANGUAGES)("in %s", (language: string) => {
  it("has the paragraph, its list and the last level's paragraph translated, on the English lines", () => {
    const english: Array<string> = lines("en", ESCALATION_RULES);
    const index: number = english.indexOf(NOT_DELIVERED_PARAGRAPH);
    const page: Array<string> = lines(language, ESCALATION_RULES);

    expect(page[index]!.trim().length).toBeGreaterThan(0);
    expect(page[index]).not.toBe(NOT_DELIVERED_PARAGRAPH);
    expect(page[index - 1]).toBe("");
    expect(page[index + 1]).toBe("");

    STILL_WAITS.forEach((item: string, at: number): void => {
      const line: string = page[index + 2 + at]!;

      expect(line.startsWith("- ")).toBe(true);
      expect(line).not.toBe(item);
    });

    // The email's item links where its bounces are set up, in the language's copy of the page.
    expect(page[index + 3]).toContain(
      `(${localizedDocsLink(language, BOUNCES_TARGET)})`,
    );
    expect(page[index + 3]).toContain("SMTP");

    const last: string = page[index + 3 + STILL_WAITS.length]!;

    expect(last.trim().length).toBeGreaterThan(0);
    expect(last).not.toBe(LAST_LEVEL_PARAGRAPH);
  });

  it("names the timeline's line as its Dashboard draws it, on the English sentence's line", () => {
    const drawn: string = drawnDashboardLabel(language, TIMELINE_LABEL);
    const index: number = lines("en", POLICIES).findIndex(
      (line: string): boolean => {
        return line.includes(TIMELINE_SENTENCE);
      },
    );

    expect(drawn).not.toBe(TIMELINE_LABEL);
    expect(lines(language, POLICIES)[index]).toContain(`**${drawn}**`);
  });

  it("answers why the next level was paged at once on the English entry's lines, naming Who Was Told as its Dashboard draws it", () => {
    const index: number = lines("en", POLICIES).indexOf(TROUBLESHOOTING_TITLE);
    const page: Array<string> = lines(language, POLICIES);

    expect(page[index + 2]).toBe("");
    expect(page[index + 3]).toContain(
      `**${drawnDashboardLabel(language, "Who Was Told")}**`,
    );
    // At the heading's anchor in the language's copy of the page.
    expect(page[index + 3]).toContain(
      `(${localizedDocsLink(language, LEVELS_TARGET)})`,
    );
    expect(page[index + 4]).toBe(":::");
  });
});
