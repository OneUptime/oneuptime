import {
  getOnCallMethodPageRecipientCode,
  ON_CALL_METHOD_DELIVERY_CHANNELS,
  ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS,
  ON_CALL_METHOD_FAILED_PAGE_COUNT,
} from "Common/Types/OnCallDutyPolicy/OnCallMethodDelivery";
import { ReadinessMethodType } from "Common/Types/OnCallDutyPolicy/OnCallReadiness";
import { getProviderDeliveryStatusMessage } from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import {
  TRANSLATED_LANGUAGES,
  localizedDocsLink,
  readPage,
} from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { readDashboardSource } from "./DocsDashboardMenus";
import { describe, expect, it } from "@jest/globals";

/*
 * READINESS COUNTS A NUMBER WHOSE LAST PAGES WERE NOT DELIVERED, AND THE
 * DOCS SAY SO (#12946).
 *
 * When the last 3 pages in the past 30 days to an SMS or WhatsApp number
 * all failed for a reason that is the number's, readiness counts it as
 * reaching nobody (OnCallMethodDelivery). The Readiness & Reports page says
 * when, how it counts again and what never counts; its status table, its
 * Status column and its troubleshooting follow. How OneUptime Reaches You
 * says what the setup checklist checks.
 *
 * An email address is judged so too (#13086), by the bounces the server's
 * own mail service reports - the mailbox gone or disabled, never a refusal
 * as spam - and one sent through a project's own SMTP server, which is
 * never reported on, counts as delivered. The page says so in a paragraph
 * of its own, right after the numbers'.
 *
 * These hold the English sentences to the engine and the Dashboard source,
 * and every translation to its English line.
 */

const READINESS: string = "on-call/readiness";
const REACHING_YOU: string = "notifications/index";

const DELIVERY_PARAGRAPH: string =
  "Readiness also looks at what became of the last pages sent to each SMS and WhatsApp number. When the last 3 in the past 30 days all failed for a reason that is the number's, such as Twilio error 30003 (the phone is off or out of reach), 30005 (the number is unknown) or 21610 (they replied STOP), that number no longer counts as reaching them. **Coverage** on their row marks it **Not delivered**, and says why, with the error code. Pages are still sent to it, and the next one that is delivered makes it count again. A failure that is not the number's, such as one of your Twilio account's, does not count. Calls and push notifications are not judged this way.";

// Where the server's mail service is set up to report bounces.
const BOUNCES_TARGET: string =
  "/docs/emails/email-providers#read-bounces-and-spam-complaints";

const EMAIL_PARAGRAPH: string = `Email addresses are judged the same way, by the emails that bounced. When the last 3 sent to an address in the past 30 days all bounced for a reason that is the address's, such as SMTP error 550 5.1.1 (the mailbox does not exist) or 550 5.2.1 (the mailbox is disabled), that address no longer counts as reaching them, and **Coverage** marks it **Not delivered**, with the error code. Pages are still sent to it, and the next one that does not bounce makes it count again. A bounce for any other reason, such as an email refused as spam, does not count. Only the server's own mail service reports bounces, once it is set up to: see [Read bounces and spam complaints](${BOUNCES_TARGET}). An email sent through a project's own SMTP server is never reported on, so it counts as delivered.`;

const NEEDS_SETUP_ROW: string =
  "| **Needs setup** | They can be reached, but some severities have no rule, or the last pages sent to one of their methods were not delivered. The row counts the gaps, or says **Not delivered**. |";

const UNREACHABLE_ROW: string =
  "| **Unreachable** | Nothing reaches them: no verified method, each verified method is on a channel the project has turned off or its last pages were not delivered, or they are not a member of the project. |";

const STATUS_COLUMN_ROW: string =
  "| **Status** | **Ready**, **Unreachable**, how many gaps they have, or **Not delivered**. |";

const NOT_DELIVERED_LABEL: string = "Not delivered";

const TROUBLESHOOTING_TITLE: string =
  ":::details Someone is Unreachable, but they have a verified phone number";

const TROUBLESHOOTING_ANSWER: string =
  "Or the last pages sent to the number were not delivered: **Coverage** on their row then says so, with the error code. The number may have changed hands, the phone may be off, or they may have replied STOP. Ask them to check it under **User Settings → Notification Methods**, or to add another method. The next page delivered to it makes it count again.";

const CHECKLIST_ROW: string =
  "| **So we can reach you** | You have a method, every method you added is verified, at least one of them is on a channel the project has turned on, and none is a number or an email address whose last pages were not delivered |";

const NOTHING_REACHES_ROW: string =
  "| **Nothing can reach you yet** | None of your methods can be used: none is verified, or each verified one is on a channel this project has turned off or is a number or an email address whose last pages were not delivered |";

function lines(language: string, page: string): Array<string> {
  return readPage(language, page).split("\n");
}

// What a carrier's report writes on an SMS's notification (API/SMS.ts).
function smsUndelivered(code: string): {
  status: UserNotificationStatus;
  statusMessage: string;
} {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Undelivered",
      messageId: "SM0123",
      errorCode: code,
    }),
  };
}

// What a bounce the server's own mail service reported writes on an email's notification (EmailEventRecorder).
function emailBounced(
  code: string,
  answer: string,
): {
  status: UserNotificationStatus;
  statusMessage: string;
} {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Bounced",
      errorCode: code,
      providerError: answer,
    }),
  };
}

describe("the engine the pages describe", () => {
  it("judges the last 3 pages of the past 30 days, to SMS and WhatsApp numbers and email addresses only", () => {
    expect(ON_CALL_METHOD_FAILED_PAGE_COUNT).toBe(3);
    expect(ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS).toBe(30);
    expect([...ON_CALL_METHOD_DELIVERY_CHANNELS].sort()).toEqual(
      [
        ReadinessMethodType.SMS,
        ReadinessMethodType.WhatsApp,
        ReadinessMethodType.Email,
      ].sort(),
    );
  });

  it("counts the bounces the email paragraph names as the address's, and a refusal as spam as not (#13086)", () => {
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: emailBounced(
          "5.1.1",
          "550 5.1.1 The email account that you tried to reach does not exist.",
        ),
      }),
    ).toBe("550 5.1.1");
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: emailBounced(
          "5.2.1",
          "550 5.2.1 The email account that you tried to reach is disabled.",
        ),
      }),
    ).toBe("550 5.2.1");
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: emailBounced("5.7.1", "550 5.7.1 Message rejected as spam."),
      }),
    ).toBeNull();
  });

  it("counts the codes the page names as the number's, and one of the account's as not", () => {
    for (const code of ["30003", "30005"]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.SMS,
          page: smsUndelivered(code),
        }),
      ).toBe(code);
    }

    // A STOP refuses the send: its code is on the SMS's log.
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.SMS,
        page: {
          status: UserNotificationStatus.Error,
          statusMessage: "Attempt to send to unsubscribed recipient",
          sendErrorCode: "21610",
        },
      }),
    ).toBe("21610");

    // The account's own: suspended.
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.SMS,
        page: smsUndelivered("30002"),
      }),
    ).toBeNull();
  });

  it("draws the Status column's and Coverage's Not delivered as the page names it", () => {
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/Readiness/ReadinessTypes.ts",
      ),
    ).toContain(`translateTemplate("${NOT_DELIVERED_LABEL}")`);
    expect(readDashboardSource("Pages/OnCallDuty/Readiness.tsx")).toContain(
      `text="${NOT_DELIVERED_LABEL}"`,
    );
  });
});

describe("the English Readiness & Reports page", () => {
  const page: Array<string> = lines("en", READINESS);

  it("says what Needs setup and Unreachable now cover, in the status table", () => {
    expect(page).toContain(NEEDS_SETUP_ROW);
    expect(page).toContain(UNREACHABLE_ROW);
    expect(page.indexOf(UNREACHABLE_ROW)).toBe(
      page.indexOf(NEEDS_SETUP_ROW) + 1,
    );
  });

  it("says when a number stops counting, and how it counts again, right after the gaps", () => {
    const index: number = page.indexOf(DELIVERY_PARAGRAPH);

    expect(index).toBeGreaterThan(page.indexOf(UNREACHABLE_ROW));
    expect(page[index - 1]).toBe("");
    expect(
      page[index - 2]!.startsWith("A gap is a severity with no rule"),
    ).toBe(true);
    expect(page[index + 1]).toBe("");
  });

  it("says when an email address stops counting, in a paragraph of its own right after the numbers', and whose bounces are read", () => {
    const index: number = page.indexOf(EMAIL_PARAGRAPH);

    expect(index).toBe(page.indexOf(DELIVERY_PARAGRAPH) + 2);
    expect(page[index - 1]).toBe("");
    expect(page[index + 1]).toBe("");
  });

  it("names Not delivered in the Status column", () => {
    expect(page).toContain(STATUS_COLUMN_ROW);
  });

  it("answers it under the troubleshooting entry about a verified phone number", () => {
    const index: number = page.indexOf(TROUBLESHOOTING_TITLE);

    expect(index).toBeGreaterThan(page.indexOf("## Troubleshooting"));
    expect(page[index + 2]).toBe("");
    expect(page[index + 3]).toBe(TROUBLESHOOTING_ANSWER);
    expect(page[index + 4]).toBe(":::");
  });

  it("draws the check in the flowchart, between a usable method and the rules", () => {
    const chart: string = page.join("\n");

    expect(chart).toContain(
      'usable -->|Yes| delivered{"Were their last pages<br/>delivered?"}',
    );
    expect(chart).toContain('delivered -->|"Not on any method"| unreachable');
    expect(chart).toContain('delivered -->|"Not on one method"| setup');
    expect(chart).toContain("delivered -->|Yes| rules{");
  });
});

describe("the English How OneUptime Reaches You page", () => {
  const page: Array<string> = lines("en", REACHING_YOU);

  it("says what the setup checklist checks, and when nothing can reach you", () => {
    expect(page).toContain(CHECKLIST_ROW);
    expect(page).toContain(NOTHING_REACHES_ROW);

    const model: string = readDashboardSource(
      "Components/UserSettings/SetupChecklist/ChecklistModel.ts",
    );

    expect(model).toContain('key: "pages-delivered"');
  });
});

describe.each(TRANSLATED_LANGUAGES)("in %s", (language: string) => {
  it("has the paragraph translated, on the English line", () => {
    const index: number = lines("en", READINESS).indexOf(DELIVERY_PARAGRAPH);
    const page: Array<string> = lines(language, READINESS);

    expect(page[index]!.trim().length).toBeGreaterThan(0);
    expect(page[index]).not.toBe(DELIVERY_PARAGRAPH);
    expect(page[index - 1]).toBe("");
    expect(page[index + 1]).toBe("");
  });

  it("names Not delivered as its Dashboard draws it, on the English lines that name it", () => {
    const drawn: string = drawnDashboardLabel(language, NOT_DELIVERED_LABEL);
    const english: Array<string> = lines("en", READINESS);
    const page: Array<string> = lines(language, READINESS);

    expect(drawn).not.toBe(NOT_DELIVERED_LABEL);
    expect(page[english.indexOf(NEEDS_SETUP_ROW)]).toContain(`**${drawn}**`);
    expect(page[english.indexOf(DELIVERY_PARAGRAPH)]).toContain(`**${drawn}**`);
    expect(page[english.indexOf(STATUS_COLUMN_ROW)]).toContain(`**${drawn}**`);
  });

  it("has the email addresses' paragraph translated, on the English line, naming Not delivered as its Dashboard draws it, and linking where bounces are set up in its own copy", () => {
    const index: number = lines("en", READINESS).indexOf(EMAIL_PARAGRAPH);
    const page: Array<string> = lines(language, READINESS);

    expect(page[index]!.trim().length).toBeGreaterThan(0);
    expect(page[index]).not.toBe(EMAIL_PARAGRAPH);
    expect(page[index - 1]).toBe("");
    expect(page[index + 1]).toBe("");
    expect(page[index]).toContain(
      `**${drawnDashboardLabel(language, NOT_DELIVERED_LABEL)}**`,
    );
    expect(page[index]).toContain("550 5.1.1");
    expect(page[index]).toContain(
      `(${localizedDocsLink(language, BOUNCES_TARGET)})`,
    );
  });
});
