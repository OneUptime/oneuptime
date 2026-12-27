import { CALL_VOICE_VALUES } from "../../Types/Call/CallVoice";
import ServerTwilioEnvironment from "../../Types/CallAndSMS/ServerTwilioEnvironment";
import ServerEmailEnvironment from "../../Types/Email/ServerEmailEnvironment";
import {
  getSendingEnvironmentCase,
  getSendingEnvironmentCases,
  SendingEnvironmentCase,
} from "../Helpers/SendingEnvironmentAnswers";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ADMIN DASHBOARD READS WHAT THE SERVER SAYS OF THE VARIABLES IT SENDS
 * WITH: every answer the server's own test holds it to
 * (rust/crates/ou-domain-core/tests/domain/server_config.rs), without a
 * field lost on the way.
 */

type NamedCase = [string, SendingEnvironmentCase];

const named: (cases: Array<SendingEnvironmentCase>) => Array<NamedCase> = (
  cases: Array<SendingEnvironmentCase>,
): Array<NamedCase> => {
  return cases.map((each: SendingEnvironmentCase): NamedCase => {
    return [each.name, each];
  });
};

describe("What the server tells of the variables it sends with", () => {
  test.each(named(getSendingEnvironmentCases("twilio")))(
    "of SMS and calls: %s",
    (_name: string, { answer }: SendingEnvironmentCase) => {
      expect(ServerTwilioEnvironment.answerFromJSON(answer)).toEqual(answer);
    },
  );

  test.each(named(getSendingEnvironmentCases("email")))(
    "of email: %s",
    (_name: string, { answer, environment }: SendingEnvironmentCase) => {
      expect(ServerEmailEnvironment.answerFromJSON(answer)).toEqual(answer);
      // The email variables have a reading in this code too, which says the same.
      expect(
        ServerEmailEnvironment.toAnswer(
          ServerEmailEnvironment.read(environment),
        ),
      ).toEqual(answer);
    },
  );

  test("a call voice it does not offer is answered with every voice the page offers", () => {
    expect(
      getSendingEnvironmentCase(
        "twilio",
        "a voice that is none, and a switch that is neither",
      ).answer["callVoiceProblem"],
    ).toContain(`Set it to one of ${CALL_VOICE_VALUES.join(", ")}, or`);
  });
});
