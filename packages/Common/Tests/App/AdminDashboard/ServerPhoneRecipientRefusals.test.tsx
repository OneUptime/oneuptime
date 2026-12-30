import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import ServerPhoneRecipientRefusals, {
  getPhoneRecipientRefusals,
  SERVER_PHONE_RECIPIENT_REFUSALS_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/ServerSetup/ServerPhoneRecipientRefusals";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingRecipientRefusal,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  ServerSetupCheckId,
  ServerSetupChecklistAnswer,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * NUMBERS TWILIO COULD NOT REACH, WHILE SMS AND CALLS WORK (#12941).
 *
 * One subscriber who replied STOP put the server's SMS in Failing for every
 * admin. Such a refusal is now kept with its number, and Settings > Call and
 * SMS lists it under the test card - which number, by SMS or by call, when,
 * and what Twilio's code means - as Settings > Emails lists the addresses
 * the mail server refused.
 */

const STOP: ServerSendingRecipientRefusal = {
  recipient: "+15555550123",
  reason:
    "Twilio error 21610: The recipient replied STOP, so Twilio no longer sends them SMS from this number.",
  at: "2026-12-04T09:18:00.000Z",
};

const NOT_VALID: ServerSendingRecipientRefusal = {
  recipient: "+15555550199",
  reason: "Twilio error 21211: The number is not a valid phone number.",
  at: "2026-12-04T10:00:00.000Z",
};

function channel(
  name: ServerSendingChannel,
  refusals: Array<ServerSendingRecipientRefusal>,
): ServerChannelStatus {
  const status: ServerChannelStatus = {
    channel: name,
    state: ServerSendingState.Working,
    hasWorked: true,
    lastWorkedAt: "2026-12-04T08:00:00.000Z",
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };

  if (refusals.length > 0) {
    status.recipientRefusals = refusals;
  }

  return status;
}

// The checklist as the browser parses it, with SMS's and calls' status on their check.
function checklist(
  sms: Array<ServerSendingRecipientRefusal>,
  call: Array<ServerSendingRecipientRefusal>,
): ServerSetupChecklistAnswer | null {
  return ServerSetupChecklistUtil.parseAnswer(
    JSON.parse(
      JSON.stringify({
        checks: [
          {
            id: ServerSetupCheckId.SmsAndCalls,
            status: ServerSetupStatus.Done,
            time: null,
            sentThrough: "Twilio",
            reason: null,
            channels: [
              {
                ...channel(ServerSendingChannel.SMS, sms),
                sentThrough: "Twilio",
              },
              {
                ...channel(ServerSendingChannel.Call, call),
                sentThrough: "Twilio",
              },
            ],
          },
        ],
        openRequired: [],
        isHiddenForReader: false,
      }),
    ),
  );
}

afterEach(() => {
  cleanup();
});

describe("the numbers Settings > Call and SMS lists", () => {
  test("the list's words name no provider: SMS and calls can go out through another than Twilio", () => {
    expect(JSON.stringify(SERVER_PHONE_RECIPIENT_REFUSALS_COPY)).not.toContain(
      "Twilio",
    );
  });

  test("each number, how and when it was not reached, and what Twilio's code means", () => {
    render(
      <ServerPhoneRecipientRefusals
        refusals={[
          { channel: ServerSendingChannel.Call, refusal: NOT_VALID },
          { channel: ServerSendingChannel.SMS, refusal: STOP },
        ]}
      />,
    );

    const list: HTMLElement = screen.getByTestId(
      "server-phone-recipient-refusals",
    );

    expect(list).toHaveTextContent(SERVER_PHONE_RECIPIENT_REFUSALS_COPY.title);
    expect(list).toHaveTextContent("Other SMS and calls went out");

    const rows: Array<HTMLElement> = within(list).getAllByTestId(
      "server-phone-recipient-refusal",
    );

    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("+15555550199");
    expect(rows[0]).toHaveTextContent("A call to it failed on");
    expect(rows[0]).toHaveTextContent("not a valid phone number");
    expect(rows[1]).toHaveTextContent("+15555550123");
    expect(rows[1]).toHaveTextContent("An SMS to it failed on");
    expect(rows[1]).toHaveTextContent("replied STOP");
  });

  test("draws nothing with no numbers", () => {
    render(<ServerPhoneRecipientRefusals refusals={[]} />);

    expect(screen.queryByTestId("server-phone-recipient-refusals")).toBeNull();
  });

  test("reads them from the checklist's SMS and calls check, newest first, as the browser parses it", () => {
    expect(getPhoneRecipientRefusals(checklist([STOP], [NOT_VALID]))).toEqual([
      { channel: ServerSendingChannel.Call, refusal: NOT_VALID },
      { channel: ServerSendingChannel.SMS, refusal: STOP },
    ]);
    expect(getPhoneRecipientRefusals(checklist([], []))).toEqual([]);
    expect(getPhoneRecipientRefusals(null)).toEqual([]);
  });
});

describe("in every language the Admin Dashboard speaks", () => {
  type Locale = Record<string, unknown>;

  const readLocale: (locale: string) => Locale = (locale: string): Locale => {
    return JSON.parse(
      fs.readFileSync(
        path.join(
          __dirname,
          `../../../../App/FeatureSet/AdminDashboard/src/Locales/${locale}.json`,
        ),
        "utf8",
      ),
    ) as Locale;
  };

  const WORDS: Array<string> = Object.values(
    SERVER_PHONE_RECIPIENT_REFUSALS_COPY,
  );

  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
    (locale: string) => {
      const english: Locale = readLocale("en");
      const translated: Locale = readLocale(locale);

      for (const words of WORDS) {
        expect(english[words]).toBe(words);
        expect(typeof translated[words]).toBe("string");
        expect(
          getTemplatePlaceholders(translated[words] as string).sort(),
        ).toEqual(getTemplatePlaceholders(words).sort());
      }
    },
  );
});
