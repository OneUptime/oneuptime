import BadDataException from "../../../Types/Exception/BadDataException";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonInfo,
  NotificationDeliveryReasonSource,
} from "../../../Types/NotificationDelivery/NotificationDeliveryReason";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHY A NOTIFICATION FAILED, AS A CODE OF A BOUNDED SET (#12948).
 *
 * OneUptime Health > Delivery counts failed messages by why, and keeps each
 * why in Valkey: so a why is a provider's code - Twilio's, a mail server's
 * reply, an HTTP status, Slack's, Expo's, Meta's, a network error's - and
 * never a provider's words, which name the numbers and the addresses they
 * refused. These pin what is read from what a send threw, what is kept,
 * and what the page says each code means.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

// An Error carrying fields, as the providers' clients throw them.
function errorWith(message: string, fields: Record<string, unknown>): Error {
  return Object.assign(new Error(message), fields);
}

describe("a code as it is kept", () => {
  test("each source keeps a code as it writes one", () => {
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Twilio,
        20003,
      ),
    ).toBe("twilio:20003");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Twilio,
        " 30034 ",
      ),
    ).toBe("twilio:30034");
    expect(
      NotificationDeliveryReason.of(NotificationDeliveryReasonSource.Smtp, 535),
    ).toBe("smtp:535");
    expect(
      NotificationDeliveryReason.of(NotificationDeliveryReasonSource.Http, 401),
    ).toBe("http:401");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Telegram,
        "403",
      ),
    ).toBe("telegram:403");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Expo,
        "DeviceNotRegistered",
      ),
    ).toBe("expo:DeviceNotRegistered");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Slack,
        "channel_not_found",
      ),
    ).toBe("slack:channel_not_found");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Network,
        "ECONNREFUSED",
      ),
    ).toBe("net:ECONNREFUSED");
    expect(
      NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Meta,
        131026,
      ),
    ).toBe("meta:131026");
  });

  test("a code its source does not write is not kept", () => {
    const refused: Array<[NotificationDeliveryReasonSource, unknown]> = [
      [NotificationDeliveryReasonSource.Twilio, "abc"],
      [NotificationDeliveryReasonSource.Twilio, 401],
      [NotificationDeliveryReasonSource.Smtp, 600],
      [NotificationDeliveryReasonSource.Smtp, "5.7.8"],
      [NotificationDeliveryReasonSource.Http, 999],
      [NotificationDeliveryReasonSource.Http, 401.5],
      [NotificationDeliveryReasonSource.Http, -401],
      [NotificationDeliveryReasonSource.Expo, "Device Not Registered"],
      [NotificationDeliveryReasonSource.Slack, "Channel_Not_Found"],
      [NotificationDeliveryReasonSource.Network, "econnrefused"],
      [NotificationDeliveryReasonSource.Meta, "13 1026"],
      [NotificationDeliveryReasonSource.Twilio, null],
      [NotificationDeliveryReasonSource.Twilio, undefined],
      [NotificationDeliveryReasonSource.Twilio, { code: 20003 }],
      [NotificationDeliveryReasonSource.Http, ""],
    ];

    for (const [source, code] of refused) {
      expect(NotificationDeliveryReason.of(source, code)).toBeNull();
    }
  });

  test("never a phone number, an address, a space or a provider's words", () => {
    const refused: Array<[NotificationDeliveryReasonSource, unknown]> = [
      // Eight digits in a row may be a phone number.
      [NotificationDeliveryReasonSource.Slack, "user_15551234567"],
      [NotificationDeliveryReasonSource.Network, "E15551234567"],
      [NotificationDeliveryReasonSource.Meta, "15551234567"],
      [NotificationDeliveryReasonSource.Twilio, "+15551234567"],
      [NotificationDeliveryReasonSource.Slack, "someone@example.com"],
      [NotificationDeliveryReasonSource.Expo, "Not a valid push token"],
      [NotificationDeliveryReasonSource.Slack, `a${"b".repeat(48)}`],
    ];

    for (const [source, code] of refused) {
      expect(NotificationDeliveryReason.of(source, code)).toBeNull();
    }
  });

  test("a kept code is read back, and nothing else is", () => {
    expect(NotificationDeliveryReason.parse("twilio:20003")).toEqual({
      source: NotificationDeliveryReasonSource.Twilio,
      code: "20003",
    });
    expect(NotificationDeliveryReason.parse("net:ECONNREFUSED")).toEqual({
      source: NotificationDeliveryReasonSource.Network,
      code: "ECONNREFUSED",
    });

    for (const reason of [
      "",
      null,
      undefined,
      ":20003",
      "twilio:",
      "twilio:abc",
      "phone:15551234567",
      "smtp:535:extra",
      "slack:someone@example.com",
    ]) {
      expect(NotificationDeliveryReason.parse(reason)).toBeNull();
    }

    expect(NotificationDeliveryReason.isKept("")).toBe(true);
    expect(NotificationDeliveryReason.isKept("smtp:535")).toBe(true);
    expect(NotificationDeliveryReason.isKept("phone:+15551234567")).toBe(false);
  });
});

describe("why a send failed, read from what it threw", () => {
  test("Twilio's code on its RestException, with no source named", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Authenticate", {
          status: 401,
          code: 20003,
          moreInfo: "https://www.twilio.com/docs/errors/20003",
        }),
      ),
    ).toBe("twilio:20003");
  });

  test("Twilio's code when the caller says Twilio threw it", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("The 'To' number is not a valid phone number.", {
          code: 21211,
        }),
        NotificationDeliveryReasonSource.Twilio,
      ),
    ).toBe("twilio:21211");
  });

  test("a status and a code from anyone else is their HTTP status, never a Twilio code", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Unauthorized", { status: 401, code: 20003 }),
      ),
    ).toBe("http:401");
  });

  test("a mail server's reply code, before its own code", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Invalid login: 535 5.7.8 Authentication failed", {
          responseCode: 535,
          code: "EAUTH",
        }),
      ),
    ).toBe("smtp:535");
  });

  test("an HTTP status, as ours carry it, as fetch's response, or as Telegram answered it", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Service Unavailable", { statusCode: 503 }),
      ),
    ).toBe("http:503");
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Too Many Requests", { response: { status: 429 } }),
      ),
    ).toBe("http:429");
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Forbidden: bot was blocked by the user", {
          statusCode: 403,
        }),
        NotificationDeliveryReasonSource.Telegram,
      ),
    ).toBe("telegram:403");
  });

  test("Slack's and Expo's own codes", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Slack refused the message.", {
          slackCode: "channel_not_found",
        }),
      ),
    ).toBe("slack:channel_not_found");
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("Expo refused the push.", {
          expoCode: "DeviceNotRegistered",
        }),
      ),
    ).toBe("expo:DeviceNotRegistered");
  });

  test("the network's own code, on the error fetch wraps", () => {
    expect(
      NotificationDeliveryReason.fromError(
        errorWith("fetch failed", {
          cause: errorWith("connect ECONNREFUSED 10.0.0.5:587", {
            code: "ECONNREFUSED",
          }),
        }),
      ),
    ).toBe("net:ECONNREFUSED");
  });

  test("our own Exceptions are never read as a provider's code", () => {
    expect(new BadDataException("No phone number.").code).toBe(400);
    expect(
      NotificationDeliveryReason.fromError(
        new BadDataException("No phone number."),
        NotificationDeliveryReasonSource.Twilio,
      ),
    ).toBeNull();
    expect(
      NotificationDeliveryReason.fromError(
        new BadDataException("No phone number."),
      ),
    ).toBeNull();
  });

  test("nothing is read from a provider's words, or from what is no error", () => {
    expect(
      NotificationDeliveryReason.fromError(
        new Error(
          "The 'To' number +15551234567 is not a valid phone number for someone@example.com.",
        ),
      ),
    ).toBeNull();

    for (const thrown of [null, undefined, "Twilio 20003", 20003, {}]) {
      expect(NotificationDeliveryReason.fromError(thrown)).toBeNull();
    }
  });
});

describe("what the page says of a code", () => {
  test("Twilio's code: its name, what it means and Twilio's page", () => {
    const info: NotificationDeliveryReasonInfo =
      NotificationDeliveryReason.describe("twilio:20003");

    expect(info).toEqual({
      code: "twilio:20003",
      label: "Twilio 20003",
      meaning: "Twilio did not accept the account's credentials.",
      url: "https://www.twilio.com/docs/api/errors/20003",
    });
  });

  test("a mail server's code links to the troubleshooting part of the SMTP guide", () => {
    const info: NotificationDeliveryReasonInfo =
      NotificationDeliveryReason.describe("smtp:535");

    expect(info).toEqual({
      code: "smtp:535",
      label: "SMTP 535",
      meaning: "The mail server did not accept the username or the password.",
      url: "/docs/emails/smtp#troubleshooting",
    });

    // The heading the link goes to.
    expect(
      fs.readFileSync(
        path.join(
          REPOSITORY_ROOT,
          "packages/App/FeatureSet/Docs/Content/en/emails/smtp.md",
        ),
        "utf8",
      ),
    ).toMatch(/^## Troubleshooting$/m);
  });

  test("every other source: its name and its provider's page", () => {
    expect(NotificationDeliveryReason.describe("http:401")).toEqual({
      code: "http:401",
      label: "HTTP 401",
      meaning:
        "The provider did not accept the credentials: an API key, a token or a password.",
      url: "https://developer.mozilla.org/docs/Web/HTTP/Status/401",
    });
    expect(NotificationDeliveryReason.describe("net:ECONNREFUSED").label).toBe(
      "ECONNREFUSED",
    );
    expect(NotificationDeliveryReason.describe("meta:131026").meaning).toBe(
      "Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
    );
    expect(
      NotificationDeliveryReason.describe("expo:DeviceNotRegistered").url,
    ).toContain("docs.expo.dev");
    expect(
      NotificationDeliveryReason.describe("slack:not_in_channel").meaning,
    ).toBe("OneUptime's bot is not in the Slack channel.");
    expect(NotificationDeliveryReason.describe("telegram:403").meaning).toBe(
      "The person blocked the bot, or never started a chat with it.",
    );
  });

  test("a code with no words of OneUptime's keeps its provider's page", () => {
    expect(NotificationDeliveryReason.describe("http:418")).toEqual({
      code: "http:418",
      label: "HTTP 418",
      meaning: null,
      url: "https://developer.mozilla.org/docs/Web/HTTP/Status/418",
    });
  });
});
