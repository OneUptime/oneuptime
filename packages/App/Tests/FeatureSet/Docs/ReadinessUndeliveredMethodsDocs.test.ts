import {
  getOnCallMethodPageRecipientCode,
  ON_CALL_METHOD_DELIVERY_CHANNELS,
  ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS,
  ON_CALL_METHOD_FAILED_PAGE_COUNT,
} from "Common/Types/OnCallDutyPolicy/OnCallMethodDelivery";
import { ReadinessMethodType } from "Common/Types/OnCallDutyPolicy/OnCallReadiness";
import { getProviderDeliveryStatusMessage } from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { TRANSLATED_LANGUAGES, readPage } from "./DocsContentSupport";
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
 * These hold the English sentences to the engine and the Dashboard source,
 * and every translation to its English line.
 */

const READINESS: string = "on-call/readiness";
const REACHING_YOU: string = "notifications/index";

const DELIVERY_PARAGRAPH: string =
  "Readiness also looks at what became of the last pages sent to each SMS and WhatsApp number. When the last 3 in the past 30 days all failed for a reason that is the number's, such as Twilio error 30003 (the phone is off or out of reach), 30005 (the number is unknown) or 21610 (they replied STOP), that number no longer counts as reaching them. **Coverage** on their row marks it **Not delivered**, and says why, with the error code. Pages are still sent to it, and the next one that is delivered makes it count again. A failure that is not the number's, such as one of your Twilio account's, does not count. Calls, emails and push notifications are not judged this way.";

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
  "| **So we can reach you** | You have a method, every method you added is verified, at least one of them is on a channel the project has turned on, and none is a number whose last pages were not delivered |";

const NOTHING_REACHES_ROW: string =
  "| **Nothing can reach you yet** | None of your methods can be used: none is verified, or each verified one is on a channel this project has turned off or is a number whose last pages were not delivered |";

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

describe("the engine the pages describe", () => {
  it("judges the last 3 pages of the past 30 days, to SMS and WhatsApp numbers only", () => {
    expect(ON_CALL_METHOD_FAILED_PAGE_COUNT).toBe(3);
    expect(ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS).toBe(30);
    expect([...ON_CALL_METHOD_DELIVERY_CHANNELS].sort()).toEqual(
      [ReadinessMethodType.SMS, ReadinessMethodType.WhatsApp].sort(),
    );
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
});
