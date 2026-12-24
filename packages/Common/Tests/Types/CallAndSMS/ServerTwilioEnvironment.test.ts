import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import ServerTwilioEnvironment, {
  SERVER_TWILIO_ENVIRONMENT_ROUTE,
  ServerTwilioEnvironmentAnswer,
} from "../../../Types/CallAndSMS/ServerTwilioEnvironment";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * What the Admin Dashboard reads of the server's answer about the variables
 * that set its SMS and calls. That every answer of the server reads back as
 * it was sent is in Tests/Types/SendingEnvironmentAnswers.
 */

const NOTHING_SET: ServerTwilioEnvironmentAnswer = {
  isSetByEnvironment: false,
  usedFor: null,
  accountSid: null,
  hasAuthToken: false,
  primaryPhoneNumber: null,
  secondaryPhoneNumbers: null,
  smsPhoneNumbers: null,
  problems: [],
  isCallVoiceSetByEnvironment: false,
  callVoice: null,
  callVoiceProblem: null,
  isLetProjectsChooseCallVoiceSetByEnvironment: false,
  letProjectsChooseCallVoice: false,
  letProjectsChooseCallVoiceProblem: null,
  smsProvider: null,
  callProvider: null,
};

const read: (json: unknown) => ServerTwilioEnvironmentAnswer = (
  json: unknown,
): ServerTwilioEnvironmentAnswer => {
  return ServerTwilioEnvironment.answerFromJSON(json);
};

describe("the server's answer about its variables", () => {
  test("is asked for at one route", () => {
    expect(SERVER_TWILIO_ENVIRONMENT_ROUTE).toBe(
      "/global-config/twilio-environment",
    );
  });

  test.each([null, undefined, "", "set", 1, true, [], [{}], {}])(
    "that is none reads as nothing set, so the page shows what is saved: %j",
    (json: unknown) => {
      expect(read(json)).toEqual(NOTHING_SET);
    },
  );

  test("from a server that says less than the page asks reads the rest as not set", () => {
    expect(
      read({ isSetByEnvironment: true, accountSid: "AC0123456789" }),
    ).toEqual({
      ...NOTHING_SET,
      isSetByEnvironment: true,
      accountSid: "AC0123456789",
    });
  });

  test("has each field only as its own type", () => {
    expect(
      read({
        isSetByEnvironment: "true",
        // The answer's words for a use, never the variable's.
        usedFor: "sms-only",
        accountSid: 7,
        hasAuthToken: "yes",
        primaryPhoneNumber: "   ",
        secondaryPhoneNumbers: ["+447700900123"],
        smsPhoneNumbers: null,
        problems: ["one", 2, "", null, "two"],
        isCallVoiceSetByEnvironment: "true",
        callVoice: "Polly.Nobody-Neural",
        callVoiceProblem: 7,
        isLetProjectsChooseCallVoiceSetByEnvironment: 1,
        letProjectsChooseCallVoice: 1,
        letProjectsChooseCallVoiceProblem: [],
        smsProvider: "Amazon SNS",
        callProvider: [],
      }),
    ).toEqual({ ...NOTHING_SET, problems: ["one", "two"] });
  });

  test("has a voice only from the ones OneUptime offers", () => {
    expect(read({ callVoice: " Polly.Amy-Neural " }).callVoice).toBe(
      "Polly.Amy-Neural",
    );
    expect(read({ callVoice: "Polly.Joanna" }).callVoice).toBeNull();
  });

  test.each([
    [true, true, true],
    [true, false, false],
    [false, true, false],
    [true, "true", false],
    [undefined, true, false],
  ] as Array<[unknown, unknown, boolean]>)(
    "lets projects choose their voice only while its variable is the switch, and on: %j, %j",
    (isSet: unknown, isOn: unknown, expected: boolean) => {
      expect(
        read({
          isLetProjectsChooseCallVoiceSetByEnvironment: isSet,
          letProjectsChooseCallVoice: isOn,
        }).letProjectsChooseCallVoice,
      ).toBe(expected);
    },
  );

  test.each(["smsProvider", "callProvider"] as const)(
    "names the provider of a channel only from the ones OneUptime knows: %s",
    (channel: "smsProvider" | "callProvider") => {
      const readProvider: (
        said: JSONObject,
      ) => ServerTwilioEnvironmentAnswer["smsProvider"] = (
        said: JSONObject,
      ): ServerTwilioEnvironmentAnswer["smsProvider"] => {
        return read({ [channel]: said })[channel];
      };

      expect(readProvider({ provider: "Telnyx", problem: null })).toEqual({
        provider: CallAndSmsProviderType.Telnyx,
        problem: null,
      });
      expect(
        readProvider({ provider: "telnix", problem: "It is unknown." }),
      ).toEqual({ provider: null, problem: "It is unknown." });
      // The variable is set, whatever else is said of it.
      expect(readProvider({})).toEqual({ provider: null, problem: null });
      expect(readProvider({ provider: "Telnyx", problem: 7 })).toEqual({
        provider: CallAndSmsProviderType.Telnyx,
        problem: null,
      });
    },
  );
});
