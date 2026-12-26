import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import CloudCostReport from "../../../Models/DatabaseModels/CloudCostReport";
import { CLOUD_COST_REPORT_NOT_READ } from "../../../Types/Cloud/CloudCostReportSendErrors";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import { sayErrorMessage } from "../../../UI/Utils/ErrorInSentence";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * What a cost report's last send came to (#17781). A send that reached
 * nobody - the figures could not be read, and OneUptime tries again until
 * the next report is due - is "Not sent", also for a report that went out
 * before; and the report's preview says who is still without it, and which
 * report was given up.
 */

const fetchPreviewMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Reports/CloudCostReportApi",
  () => {
    return {
      __esModule: true,
      fetchCloudCostReportPreview: (...args: Array<unknown>): unknown => {
        return fetchPreviewMock(...args);
      },
      sendCloudCostReportCopy: async (): Promise<string> => {
        return "";
      },
    };
  },
);

import CloudCostReportPreviewModal, {
  LAST_SEND_LEFT_OUT,
  LAST_SEND_WENT_WRONG,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Reports/CloudCostReportPreviewModal";
import {
  getLastSend,
  LastSend,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/Reports";

type Locale = Record<string, string>;

const ENGLISH: Translator = createTranslator((text: string) => {
  return (englishLocale as unknown as Locale)[text];
}, "en");

const GERMAN: Translator = createTranslator((text: string) => {
  return (germanLocale as unknown as Locale)[text];
}, "de");

const NOT_READ: string = CLOUD_COST_REPORT_NOT_READ[0]!;

const GIVEN_UP: string =
  "The report that was due on 2026-12-14 07:00 UTC did not reach everyone before this one was due.";

function result(data: JSONObject): JSONObject {
  return {
    sentAt: "2026-12-14T07:00:00.000Z",
    people: 0,
    groupSections: 0,
    addresses: 0,
    channels: 0,
    skipped: [],
    errors: [],
    ...data,
  };
}

function lastSend(data: {
  lastSentAt?: string;
  lastSendResult?: JSONObject;
}): LastSend {
  const report: CloudCostReport = new CloudCostReport();

  if (data.lastSentAt) {
    report.lastSentAt = new Date(data.lastSentAt);
  }

  if (data.lastSendResult) {
    report.lastSendResult = data.lastSendResult;
  }

  return getLastSend(report, ENGLISH);
}

describe("the Last Send of a cost report", () => {
  const lastSentAt: string = "2026-12-07T07:00:30.000Z";

  test("a send that reached nobody is Not sent, also after one that did", () => {
    const unread: JSONObject = result({ errors: [NOT_READ] });

    for (const report of [
      { lastSendResult: unread },
      { lastSendResult: unread, lastSentAt },
    ]) {
      expect(lastSend(report)).toEqual({
        text: "Not sent",
        tone: PillTone.Danger,
      });
    }
  });

  test("a send that reached someone says when, and how many it left out", () => {
    const whole: LastSend = lastSend({
      lastSentAt,
      lastSendResult: result({ people: 2 }),
    });

    expect(whole.text).toMatch(/^Sent .*Dec/);
    expect(whole.text).not.toContain("left out");
    expect(whole.tone).toBe(PillTone.Success);

    const inPart: LastSend = lastSend({
      lastSentAt,
      lastSendResult: result({
        channels: 1,
        skipped: [{ who: "Sam", reason: "may-not-read" }],
        errors: ["finance@example.com: No such mailbox."],
      }),
    });

    expect(inPart.text).toMatch(/^Sent .*, 2 left out$/);
    expect(inPart.tone).toBe(PillTone.Warning);
  });

  test("a report that was never sent says so", () => {
    expect(lastSend({})).toEqual({
      text: "Not sent yet",
      tone: PillTone.Neutral,
    });
  });
});

describe("the preview of a cost report", () => {
  beforeEach(() => {
    fetchPreviewMock.mockReset();
    // The figures cannot be read now either.
    fetchPreviewMock.mockImplementation(async (): Promise<unknown> => {
      throw new Error("ClickHouse does not answer.");
    });
  });

  afterEach(() => {
    cleanup();
  });

  test("says what went wrong in the last send", async () => {
    render(
      <CloudCostReportPreviewModal
        reportId={new ObjectID("7e7e7e7e-0000-4000-8000-0000000000aa")}
        lastSendResult={result({
          errors: [GIVEN_UP, "finance@example.com: No such mailbox."],
        })}
        onClose={() => {}}
      />,
    );

    const wentWrong: HTMLElement = await screen.findByTestId(
      "cloud-cost-report-went-wrong",
    );

    expect(within(wentWrong).getByText(LAST_SEND_WENT_WRONG)).toBeVisible();
    expect(
      within(wentWrong)
        .getAllByRole("listitem")
        .map((line: HTMLElement): string | null => {
          return line.textContent;
        }),
    ).toEqual([GIVEN_UP, "finance@example.com: No such mailbox."]);
    expect(screen.queryByText(LAST_SEND_LEFT_OUT)).toBeNull();
  });

  test("says it in the reader's language", () => {
    for (const [said, inGerman] of [
      [NOT_READ, "Der Bericht konnte nicht gelesen werden. OneUptime"],
      [
        `Vera Viewer: ${NOT_READ}`,
        "Vera Viewer: Der Bericht konnte nicht gelesen werden. OneUptime",
      ],
      [GIVEN_UP, "Der am 2026-12-14 07:00 UTC fällige Bericht"],
    ] as Array<[string, string]>) {
      expect(sayErrorMessage(said, GERMAN)).toContain(inGerman);
    }

    // What a mail server answered is said as it came.
    expect(
      sayErrorMessage("finance@example.com: No such mailbox.", GERMAN),
    ).toBe("finance@example.com: No such mailbox.");
  });
});
