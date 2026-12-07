import WhatsAppSendFailure, {
  WHATSAPP_SERVER_CODES,
  readWhatsAppCode,
} from "../../../Types/WhatsApp/WhatsAppSendFailure";
import { ServerSendingFailureScope } from "../../../Types/ServerSending/ServerSendingStatus";
import { ServerDeliveryFailureKind } from "../../../Types/ServerSending/ServerDeliveryHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * WHOSE A REFUSAL OF META'S WHATSAPP CLOUD API IS (#12941).
 *
 * One recipient who does not use WhatsApp put the server's WhatsApp in
 * Failing, and Admin Health told the admin to check the credentials. Meta's
 * code says whose a refusal is.
 */

describe("whose a refusal is, by Meta's code", () => {
  test.each([
    ["131026", "a message Meta could not deliver to the number"],
    ["131047", "a person who has not written in 24 hours"],
  ])("%s, %s, is that number's", (code: string) => {
    expect(WhatsAppSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Recipient,
    );
    expect(WhatsAppSendFailure.getScope(code)).toBe(
      ServerSendingFailureScope.Recipient,
    );
  });

  test.each([
    ["130429", "the account's rate limit"],
    ["131056", "too many messages to one number"],
  ])("%s, %s, is Meta asking to slow down", (code: string) => {
    expect(WhatsAppSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Throttled,
    );
  });

  test.each([
    ["190", "an access token Meta does not accept"],
    ["131031", "a locked account"],
    ["131042", "a payment problem"],
  ])("%s, %s, is the server's", (code: string) => {
    expect(WHATSAPP_SERVER_CODES).toContain(code);
    expect(WhatsAppSendFailure.getScope(Number(code))).toBe(
      ServerSendingFailureScope.Server,
    );
  });

  test("a code the table does not know, or none, is the server's: a real outage is never hidden", () => {
    for (const code of [131000, "100", undefined, null, "", {}]) {
      expect(WhatsAppSendFailure.getScope(code)).toBe(
        ServerSendingFailureScope.Server,
      );
    }
  });

  test("a code is read from the number Meta's API answers or the text a webhook carries", () => {
    expect(readWhatsAppCode(131026)).toBe("131026");
    expect(readWhatsAppCode(" 190 ")).toBe("190");
    expect(readWhatsAppCode("abc")).toBe(null);
    expect(readWhatsAppCode(0)).toBe(null);
  });
});

describe("what a refusal says", () => {
  test("a code OneUptime has words for: its words, with Meta's code", () => {
    expect(
      WhatsAppSendFailure.describe({
        code: 131026,
        message: "Message undeliverable",
      }),
    ).toBe(
      "Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
    );
  });

  test("any other: Meta's words, with its code", () => {
    expect(
      WhatsAppSendFailure.describe({
        code: 131000,
        message: "Something went wrong",
      }),
    ).toBe("Something went wrong (Meta error 131000)");
    expect(WhatsAppSendFailure.describe({ code: null, message: "" })).toBe(
      "Meta refused the WhatsApp message.",
    );
  });
});

/*
 * Whose it is that a message Meta took was then not delivered (#12936), by
 * the code its status webhook reported.
 */
describe("whose a message not delivered is, by Meta's code", () => {
  test.each(["131026", 131047])("%s: that number's", (code: unknown) => {
    expect(WhatsAppSendFailure.getDeliveryKind(code)).toBe(
      ServerDeliveryFailureKind.Recipient,
    );
  });

  test.each(["190", "368", 131031, "131042"])(
    "%s: the account's - one is enough",
    (code: unknown) => {
      expect(WhatsAppSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Account,
      );
    },
  );

  test.each(["130429", 131056])(
    "%s: Meta asking the account to slow down",
    (code: unknown) => {
      expect(WhatsAppSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Sender,
      );
    },
  );

  test.each(["131000", "131049", null, undefined, "x"])(
    "%s: unclear",
    (code: unknown) => {
      expect(WhatsAppSendFailure.getDeliveryKind(code)).toBe(
        ServerDeliveryFailureKind.Unclear,
      );
    },
  );

  test("368 is said in OneUptime's words", () => {
    expect(WhatsAppSendFailure.describe({ code: 368, message: "x" })).toBe(
      "Meta error 368: Meta has blocked the WhatsApp Business account for a while for going against its policies.",
    );
  });
});
