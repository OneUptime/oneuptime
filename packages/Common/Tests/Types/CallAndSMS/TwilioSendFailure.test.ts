import TwilioSendFailure, {
  HIDDEN_PHONE_NUMBER,
  TWILIO_SERVER_CODES,
  TwilioSendFailureOutcome,
  readTwilioCode,
} from "../../../Types/CallAndSMS/TwilioSendFailure";
import { ServerSendingFailureScope } from "../../../Types/ServerSending/ServerSendingStatus";
import { ServerDeliveryFailureKind } from "../../../Types/ServerSending/ServerDeliveryHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * WHOSE A TWILIO REFUSAL IS (#12941).
 *
 * One subscriber who replied STOP put the server's SMS in Failing for every
 * admin, and told every project the server could not send SMS, while every
 * other SMS went out. Twilio's code now says whose a refusal is: one
 * number's is kept with that number, Twilio asking to slow down is the
 * server's only once it lasts, and the account's or the sending number's -
 * or a code this table does not know - is the server's, so a real outage is
 * never hidden.
 */

const RECIPIENT: string = "+15555550123";

describe("whose a refusal is, by Twilio's code", () => {
  test.each([
    ["21211", "an invalid number"],
    ["21214", "a number that cannot be reached"],
    ["21215", "a country calls may not go to"],
    ["21217", "a number that does not look valid"],
    ["21219", "a trial account calling a number it has not verified"],
    ["21408", "a country SMS may not go to"],
    ["21608", "a trial account sending to a number it has not verified"],
    ["21610", "a recipient who replied STOP"],
    ["21612", "a number the sending number cannot reach"],
    ["21614", "a number that is not a mobile"],
  ])("%s, %s, is that number's", (code: string) => {
    expect(TwilioSendFailure.getScope(code)).toBe(
      ServerSendingFailureScope.Recipient,
    );
    // The SDK gives a number, a callback posts text: the same either way.
    expect(TwilioSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Recipient,
    );
  });

  test.each([
    ["20429", "too many requests"],
    ["14107", "the SMS send rate limit"],
  ])("%s, %s, is Twilio asking to slow down", (code: string) => {
    expect(TwilioSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Throttled,
    );
  });

  test.each([
    ["20003", "credentials Twilio does not accept"],
    ["20005", "an account that is not active"],
    ["21606", "a number that cannot send SMS"],
    ["21659", "a From that is not a Twilio number"],
  ])("%s, %s, is the server's", (code: string) => {
    expect(TWILIO_SERVER_CODES).toContain(code);
    expect(TwilioSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Server,
    );
  });

  test("a code the table does not know, or none at all, is the server's: a real outage is never hidden", () => {
    for (const code of [
      30034,
      20500,
      "99999",
      null,
      undefined,
      "",
      "ECONNRESET",
      -1,
    ]) {
      expect(TwilioSendFailure.getScope(code)).toBe(
        ServerSendingFailureScope.Server,
      );
    }
  });

  test("a code is read from the number the SDK gives or the text a callback posts, and nothing else", () => {
    expect(readTwilioCode(21610)).toBe("21610");
    expect(readTwilioCode(" 30034 ")).toBe("30034");
    expect(readTwilioCode("ECONNRESET")).toBe(null);
    expect(readTwilioCode(0)).toBe(null);
    expect(readTwilioCode(1.5)).toBe(null);
    expect(readTwilioCode({})).toBe(null);
  });
});

describe("what the server keeps of a refusal", () => {
  test("one number's: kept with that number, in what its code means, never Twilio's words that name it", () => {
    const outcome: TwilioSendFailureOutcome = TwilioSendFailure.getOutcome({
      code: 21610,
      message: `Attempt to send to unsubscribed recipient ${RECIPIENT}`,
      recipient: RECIPIENT,
    });

    expect(outcome).toEqual({
      reason:
        "Twilio error 21610: The recipient replied STOP, so Twilio no longer sends them SMS from this number.",
      scope: ServerSendingFailureScope.Recipient,
      recipient: RECIPIENT,
    });
  });

  test("one number's with a code OneUptime has no words for: Twilio's words, without the numbers they name", () => {
    const outcome: TwilioSendFailureOutcome = TwilioSendFailure.getOutcome({
      code: 21217,
      message: `Phone number +1 (555) 555-0123 does not appear to be valid`,
      recipient: RECIPIENT,
    });

    expect(outcome.scope).toBe(ServerSendingFailureScope.Recipient);
    expect(outcome.reason).toBe(
      `Twilio error 21217: Phone number ${HIDDEN_PHONE_NUMBER} does not appear to be valid`,
    );
    expect(outcome.reason).not.toContain("555");
  });

  test("the server's: in Twilio's words, with its code, and no recipient", () => {
    expect(
      TwilioSendFailure.getOutcome({
        code: 20003,
        message: "Authenticate",
        recipient: RECIPIENT,
      }),
    ).toEqual({
      reason: "Authenticate (Twilio error 20003)",
      scope: ServerSendingFailureScope.Server,
    });
  });

  test("the server's, naming a number: the number is left out, so every admin who reads it does not read a person's phone", () => {
    const outcome: TwilioSendFailureOutcome = TwilioSendFailure.getOutcome({
      code: 21606,
      message:
        "The From phone number +14155550100 is not a valid, SMS-capable inbound phone number or short code for your account.",
      recipient: RECIPIENT,
    });

    expect(outcome.reason).toBe(
      `The From phone number ${HIDDEN_PHONE_NUMBER} is not a valid, SMS-capable inbound phone number or short code for your account (Twilio error 21606)`,
    );
  });

  test("Twilio asking to slow down: in its words, with its code", () => {
    expect(
      TwilioSendFailure.getOutcome({
        code: 20429,
        message: "Too Many Requests",
        recipient: RECIPIENT,
      }),
    ).toEqual({
      reason: "Too Many Requests (Twilio error 20429)",
      scope: ServerSendingFailureScope.Throttled,
    });
  });

  test("a refusal with no words, or no code, still says something", () => {
    expect(
      TwilioSendFailure.describeInTwilioWords({ code: 20003, message: "" }),
    ).toBe("Twilio error 20003");
    expect(
      TwilioSendFailure.describeInTwilioWords({ code: null, message: "" }),
    ).toBe("Twilio refused it.");
    expect(TwilioSendFailure.describeCode({ code: 30034 })).toBe(
      "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
    );
    expect(TwilioSendFailure.describeCode({ code: 30999 })).toBe(
      "Twilio error 30999",
    );
  });

  test("a code, an error count and a date are not phone numbers", () => {
    expect(
      TwilioSendFailure.withoutPhoneNumbers(
        "Twilio error 21610 on 2026-12-04, 3 of 12 messages",
      ),
    ).toBe("Twilio error 21610 on 2026-12-04, 3 of 12 messages");
    expect(
      TwilioSendFailure.withoutPhoneNumbers(
        "To +447911123456 and 4155550100 from +1 415 555 0100.",
      ),
    ).toBe(
      `To ${HIDDEN_PHONE_NUMBER} and ${HIDDEN_PHONE_NUMBER} from ${HIDDEN_PHONE_NUMBER}.`,
    );
  });
});

/*
 * Whose it is that an SMS or a call Twilio took was then not delivered
 * (#12936), by the code its status callback reported.
 */
describe("whose an SMS not delivered is, by Twilio's code", () => {
  test.each(["30003", "30004", "30005", "30006", "21610", "21614", 21211])(
    "%s: that number's",
    (code: string | number) => {
      expect(TwilioSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Recipient,
      );
    },
  );

  test.each(["30001", "30002", "30032", "30034", 30034, "20003", "21606"])(
    "%s: the sending number's or the account's",
    (code: string | number) => {
      expect(TwilioSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Sender,
      );
    },
  );

  test.each(["30007", "30008", "39999", "", null, undefined, "not a code"])(
    "%s: unclear - only a pattern across numbers says it is the server's",
    (code: unknown) => {
      expect(TwilioSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Unclear,
      );
    },
  );
});

describe("an SMS the carriers where it was going refused (#13031)", () => {
  test("30034, 30032 and 30007 are the carriers' where it was going", () => {
    for (const code of [30034, "30032", "30007", "030034"]) {
      expect(TwilioSendFailure.isBoundToDestination(code)).toBe(true);
    }
  });

  test("the number's or the account's, one recipient's, or none, are not", () => {
    for (const code of [30001, "30002", 30003, 30008, 20003, null, undefined]) {
      expect(TwilioSendFailure.isBoundToDestination(code)).toBe(false);
    }
  });
});
