import { describe, expect, test } from "@jest/globals";
import {
  getEmailBounceAddressCode,
  getEmailBounceAddressCodeMeaning,
} from "../../../Types/Email/EmailBounceCode";

/*
 * WHETHER A BOUNCE WAS THE ADDRESS'S (#13086).
 *
 * On-call readiness counts an email address as no longer getting its
 * person's pages only when its last bounces were the address's: the
 * mailbox does not exist, is disabled or full, or its domain takes no
 * email. A refusal as spam, for the sender, or for the message is the
 * sender's to fix, and an answer with no code says nothing for certain.
 * Each mail service words a bounce its own way - SendGrid's "status" and
 * "reason", Amazon SES's "status" and "diagnosticCode", Postmark's
 * "Details" - so the codes are read from the mail service's code and the
 * recipient's mail server's answer alike.
 */

describe("a bounce that is the address's", () => {
  test.each([
    [
      "5.1.1",
      "550 5.1.1 The email account that you tried to reach does not exist.",
      "550 5.1.1",
    ],
    ["5.1.2", "550 5.1.2 Host unknown: no such domain", "550 5.1.2"],
    [
      "5.1.3",
      "553 5.1.3 The recipient address is not a valid RFC 5321 address",
      "553 5.1.3",
    ],
    ["5.1.6", "550 5.1.6 Recipient no longer on server", "550 5.1.6"],
    ["5.1.10", "556 5.1.10 Recipient address has null MX", "556 5.1.10"],
    [
      "5.2.1",
      "550 5.2.1 The email account that you tried to reach is disabled.",
      "550 5.2.1",
    ],
    [
      "5.2.2",
      "552 5.2.2 The email account that you tried to reach is over quota.",
      "552 5.2.2",
    ],
    [
      "5.4.1",
      "550 5.4.1 Recipient address rejected: Access denied.",
      "550 5.4.1",
    ],
  ])(
    "%s: its reply code and its enhanced code",
    (code: string, answer: string, expected: string) => {
      expect(getEmailBounceAddressCode({ code: code, answer: answer })).toBe(
        expected,
      );
    },
  );

  test("read from the answer alone, as Postmark words it, or from the code alone, as an answer with no words", () => {
    expect(
      getEmailBounceAddressCode({
        code: null,
        answer:
          "smtp;550 5.1.1 The email account that you tried to reach does not exist.",
      }),
    ).toBe("550 5.1.1");
    expect(getEmailBounceAddressCode({ code: "5.1.1", answer: null })).toBe(
      "5.1.1",
    );
  });

  test("an answer on several lines, each with its codes", () => {
    expect(
      getEmailBounceAddressCode({
        code: "5.1.1",
        answer:
          "550-5.1.1 The email account that you tried to reach does not exist.\n550 5.1.1 Please try double-checking the recipient's email address.",
      }),
    ).toBe("550 5.1.1");
  });

  test("an answer with no enhanced code, or one that says only that it failed: by its reply code, 550, 551 or 553", () => {
    expect(
      getEmailBounceAddressCode({
        code: "550",
        answer: "550 Requested action not taken: mailbox unavailable",
      }),
    ).toBe("550");
    expect(
      getEmailBounceAddressCode({
        code: "550",
        answer: "550 5.0.0 <ana@acme.test>... User unknown",
      }),
    ).toBe("550");
    expect(
      getEmailBounceAddressCode({ code: "551", answer: "551 User not local" }),
    ).toBe("551");
    expect(
      getEmailBounceAddressCode({
        code: "553",
        answer: "553 Requested action not taken: mailbox name not allowed",
      }),
    ).toBe("553");
  });
});

describe("a bounce that is not the address's", () => {
  test.each([
    [
      "spam",
      "5.7.1",
      "550 5.7.1 Message rejected as spam by Content Filtering.",
    ],
    [
      "the sender not authenticated",
      "5.7.26",
      "550 5.7.26 This mail is unauthenticated, which poses a security risk to the sender and Gmail users",
    ],
    [
      "the sender's domain",
      "5.1.8",
      "553 5.1.8 Sender address rejected: Domain not found",
    ],
    [
      "the message too large",
      "5.3.4",
      "552 5.3.4 Message size exceeds fixed limit",
    ],
    [
      "the message too long for the mailbox",
      "5.2.3",
      "552 5.2.3 Message length exceeds administrative limit",
    ],
    [
      "a 550 whose enhanced code is the sender's",
      "5.7.1",
      "550 5.7.1 Service unavailable; client host blocked using Spamhaus",
    ],
    [
      "a generic failure with a reply code that is not the mailbox's",
      "554",
      "554 5.0.0 Service unavailable",
    ],
  ])("%s", (_name: string, code: string, answer: string) => {
    expect(
      getEmailBounceAddressCode({ code: code, answer: answer }),
    ).toBeNull();
  });

  test("an answer with no code at all, or none", () => {
    expect(
      getEmailBounceAddressCode({
        code: null,
        answer:
          "The server was unable to deliver your message (ex: unknown user, mailbox not found).",
      }),
    ).toBeNull();
    expect(getEmailBounceAddressCode({})).toBeNull();
  });

  test("never the digits of an address, a host or a longer number", () => {
    for (const answer of [
      "Delivery to user550@acme.test failed",
      "host mx550.acme.test refused the connection",
      "Remote host 10.5.1.1 said: try later",
      "Queue id 4550123 dropped",
    ]) {
      expect(getEmailBounceAddressCode({ code: null, answer: answer })).toBe(
        null,
      );
    }
  });
});

describe("what such a code means", () => {
  test("by its enhanced code where it has one, else its reply code", () => {
    expect(getEmailBounceAddressCodeMeaning("550 5.1.1")).toBe(
      "The mailbox does not exist",
    );
    expect(getEmailBounceAddressCodeMeaning("5.2.2")).toBe(
      "The mailbox is full",
    );
    expect(getEmailBounceAddressCodeMeaning("550")).toBe(
      "The mailbox is unavailable",
    );
    expect(getEmailBounceAddressCodeMeaning("554")).toBeNull();
  });
});
