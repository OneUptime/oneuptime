import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import ServerTestSendButton, {
  describeServerTestSend,
  getServerTestSendFieldName,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/ServerSetup/ServerTestSendButton";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import Email from "../../../Types/Email";
import { parseInstallationHealthActionAnswer } from "../../../Types/InstallationHealth/InstallationHealthActions";
import { JSONObject } from "../../../Types/JSON";
import { ServerSendingChannel } from "../../../Types/ServerSending/ServerSendingStatus";
import {
  isServerTestSendReasonKey,
  parseServerTestSendAnswer,
  ServerTestSendAnswer,
  ServerTestSendResult,
} from "../../../Types/ServerSetup/ServerTestSend";
import { createTranslator } from "../../../Types/Translator";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * WHAT THE RUST SERVER ANSWERS THE "SEND TEST" BUTTONS (#17157).
 *
 * rust/crates/ou-notifications/tests/fixtures/server_test_send_answers.json
 * holds what POST /server-test/{email,sms,call,push} answers for each way a
 * test can end, kept by ou-notifications' own test
 * (server_test_answers_pg.rs). Here each is given to the button that sends
 * that test: taken, the dialog closes and the page is told; else the dialog
 * says why. OneUptime Health's Send Test Email reads the same answer.
 */

const ANSWERS: Record<string, JSONObject> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-notifications/tests/fixtures/server_test_send_answers.json",
    ),
    "utf8",
  ),
) as Record<string, JSONObject>;

// The admin's own address, which the email dialog starts with.
const ADMIN_EMAIL: string = "ada@example.com";

const CHECK_CALL_AND_SMS: string =
  "Check the server's call and SMS settings, then send the test again.";

// What the reader is told of each.
const SAID: Record<string, string> = {
  "email, not set up":
    "Nothing was sent: Nothing is set up under Settings > Emails yet.",
  "email, accepted": `smtp.example.com accepted the test email to ${ADMIN_EMAIL}. If it does not arrive, look in the spam folder and in the mail server's logs.`,
  "email, refused": `smtp.example.com did not take the test email to ${ADMIN_EMAIL}. Check the server's email settings, then send the test again.`,
  "sms, not set up":
    "Nothing was sent: No Twilio account or SMS gateway is set up under Settings > Call and SMS.",
  "sms, accepted": "Twilio accepted the test SMS to +14155550100.",
  "sms, accepted by a gateway":
    "127.0.0.1 accepted the test SMS to +14155550100.",
  "sms, delivered": "Twilio delivered the test SMS to +14155550101.",
  "sms, not delivered":
    "Twilio took the test SMS to +14155550102, but could not deliver it. The details say why.",
  "sms, refused": `Twilio did not take the test SMS to +14155550103. ${CHECK_CALL_AND_SMS}`,
  "call, not set up":
    "Nothing was sent: No Twilio account or call gateway is set up under Settings > Call and SMS.",
  "call, accepted": "Twilio accepted the test call to +14155550100.",
  "call, refused": `Twilio did not place the test call to +14155550103. ${CHECK_CALL_AND_SMS}`,
  "push, not set up":
    "Nothing was sent: You have no phone or browser registered for push notifications. Register one under User Settings > Notification Methods in the Dashboard.",
  "push, turned off":
    "Nothing was sent: Push notifications are turned off under Settings > Push Notifications.",
  "push, no keys for a browser":
    "Nothing was sent: Your browsers cannot get a push from this server: it has no VAPID keys. Set VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY, or register a phone with the OneUptime On-Call app.",
  "push, accepted":
    "The test push was accepted for Pixel 9, Unknown Device. If it does not show, look at the notification settings of that phone or browser.",
  "push, accepted by some":
    "The test push was accepted for Pixel 9, Unknown Device. If it does not show, look at the notification settings of that phone or browser.",
  "push, refused":
    "None of your devices took the test push: Old phone: Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid. The device is marked as not receiving notifications; open the mobile app on it to register it again.",
};

// Refused, or not delivered: the provider's own words, under Details.
const DETAILS: Record<string, string> = {
  "email, refused": "535 5.7.8 Authentication failed",
  "sms, refused":
    "Twilio could not send this SMS: The 'To' number +14155550103 is not a valid phone number (Twilio error 21211).",
  "sms, not delivered":
    "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
  "call, refused":
    "Twilio could not place this call: The 'To' number +14155550103 is not a valid phone number (Twilio error 21211).",
};

const CASES: Array<string> = Object.keys(ANSWERS);

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

function read(name: string): ServerTestSendAnswer {
  const answer: ServerTestSendAnswer | null = parseServerTestSendAnswer(
    ANSWERS[name],
  );

  if (!answer) {
    throw new Error(`The page cannot read the answer of "${name}".`);
  }

  return answer;
}

function textOf(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "");
}

beforeEach(() => {
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
  jest.spyOn(UserUtil, "getEmail").mockReturnValue(new Email(ADMIN_EMAIL));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("what the Rust server answers a test send", () => {
  test("every way a test can end is here", () => {
    expect([...CASES].sort()).toEqual(Object.keys(SAID).sort());
    expect(
      new Set<string>(
        CASES.map((name: string): string => {
          return `${read(name).channel} ${read(name).result}`;
        }),
      ).size,
    ).toBe(13);
  });

  test.each(CASES)("%s", async (name: string) => {
    const answer: ServerTestSendAnswer = read(name);
    const testId: string = `server-test-${answer.channel}`;
    const isPush: boolean = answer.channel === ServerSendingChannel.Push;
    const onAnswer: Mock<(...args: Array<unknown>) => unknown> = jest.fn();

    const post: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, ANSWERS[name]!, {}) as never,
      );

    render(
      <ServerTestSendButton
        channel={answer.channel}
        onAnswer={onAnswer as never}
      />,
    );

    fireEvent.click(screen.getByTestId(testId));
    await flush();

    const dialog: HTMLElement = screen.getByRole("dialog");
    const isPhone: boolean =
      answer.channel === ServerSendingChannel.SMS ||
      answer.channel === ServerSendingChannel.Call;

    if (isPhone) {
      fireEvent.change(within(dialog).getByPlaceholderText("+14155550100"), {
        target: { value: answer.to },
      });
      await flush();
    }

    fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    await flush();

    const posted: { url: URL; data: JSONObject } = post.mock
      .calls[0]![0] as unknown as { url: URL; data: JSONObject };

    expect(posted.url.toString()).toContain(`/server-test/${answer.channel}`);
    expect(posted.data).toEqual(
      isPush ? {} : { [getServerTestSendFieldName(answer.channel)]: answer.to },
    );
    expect(onAnswer).toHaveBeenCalledWith(answer);
    expect(
      withoutIsolateMarks(
        describeServerTestSend(
          createTranslator((): undefined => {
            return undefined;
          }, "en"),
          answer,
        ),
      ),
    ).toBe(SAID[name]);

    if (answer.result === ServerTestSendResult.Accepted) {
      expect(screen.queryByRole("dialog")).toBeNull();
      return;
    }

    expect(textOf(screen.getByRole("dialog"))).toContain(SAID[name]);
    expect(answer.message || "").toBe(
      DETAILS[name] || SAID[name]!.replace(/^[^:]*: /, ""),
    );

    if (DETAILS[name]) {
      fireEvent.click(screen.getByTestId(`${testId}-details-toggle`));
      expect(textOf(screen.getByTestId(`${testId}-details-words`))).toBe(
        DETAILS[name],
      );
    }
  });

  test("what the settings are missing is said in the reader's language", () => {
    for (const name of [
      "email, not set up",
      "sms, not set up",
      "call, not set up",
      "push, turned off",
    ]) {
      const answer: ServerTestSendAnswer = read(name);

      expect(answer.messageWords).toEqual({
        template: answer.message,
        values: {},
      });
    }
  });

  test("why a test push did not go out is said in the reader's language", () => {
    for (const name of [
      "push, not set up",
      "push, turned off",
      "push, no keys for a browser",
    ]) {
      expect(isServerTestSendReasonKey(read(name).message!)).toBe(true);
    }
  });

  test.each(
    CASES.filter((name: string): boolean => {
      return name.startsWith("email, ");
    }),
  )("OneUptime Health reads %s too", (name: string) => {
    const isDone: boolean = read(name).result === ServerTestSendResult.Accepted;

    expect(
      parseInstallationHealthActionAnswer({
        kind: "send-test-email",
        isDone: isDone,
        words: null,
        values: { email: ADMIN_EMAIL },
        testSend: ANSWERS[name],
      })?.testSend,
    ).toEqual(read(name));
  });
});
