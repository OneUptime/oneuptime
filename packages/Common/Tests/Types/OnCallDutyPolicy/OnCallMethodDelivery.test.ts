import { describe, expect, test } from "@jest/globals";
import {
  getOnCallMethodPageRecipientCode,
  getOnCallMethodsByDelivery,
  getOnCallMethodUndelivered,
  getOnCallMethodUndeliveredReason,
  isOnCallMethodDeliveryJudged,
  ON_CALL_METHOD_FAILED_PAGE_COUNT,
  ON_CALL_METHODS_UNDELIVERED_READINESS_REASON,
  OnCallMethodPage,
  OnCallReadinessMethodRef,
} from "../../../Types/OnCallDutyPolicy/OnCallMethodDelivery";
import { ReadinessMethodType } from "../../../Types/OnCallDutyPolicy/OnCallReadiness";
import {
  getProviderDeliveryStatusMessage,
  getStuckNotificationStatusMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import UserNotificationStatus from "../../../Types/UserNotification/UserNotificationStatus";

/*
 * WHETHER A PERSON'S METHOD STILL GETS THEIR PAGES (#12946).
 *
 * Ana's verified number was ported to somebody else. Every SMS OneUptime
 * sends her now ends "undelivered" - Twilio error 30005, the number is
 * unknown - and On-Call Readiness used to call her Ready all the same. Her
 * last 3 SMS pages say otherwise: her SMS method no longer gets her pages,
 * and readiness says so, with the code. Only on what is certain: one page
 * among the last 3 that may have arrived, or that failed for a reason that
 * is not her number's, keeps the method usable, as it always was.
 *
 * Her email address is judged so too (#13086), by the bounces the server's
 * own mail service reported onto her pages: the mailbox gone (5.1.1), full
 * (5.2.2) or its domain taking no email - never a refusal as spam, or a
 * bounce whose answer names no code.
 */

// What a carrier's report writes on the notification (API/SMS.ts).
function smsReport(code: string): OnCallMethodPage {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Undelivered",
      messageId: "SM0123",
      errorCode: code,
    }),
  };
}

// A send Twilio refused: its words on the notification, its code on the SMS's log.
function smsRefused(code: string | null): OnCallMethodPage {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: "Attempt to send to unsubscribed recipient",
    sendErrorCode: code,
  };
}

// What Meta's report writes on a WhatsApp message's notification (API/WhatsApp.ts).
function whatsAppReport(providerError: string): OnCallMethodPage {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Failed",
      messageId: "wamid.1",
      providerError: providerError,
    }),
  };
}

// What a bounce the mail service reported writes on an email's notification (EmailEventRecorder).
function emailBounce(
  code: string | undefined,
  answer: string | undefined,
): OnCallMethodPage {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Bounced",
      errorCode: code,
      providerError: answer,
    }),
  };
}

const MAILBOX_GONE: OnCallMethodPage = emailBounce(
  "5.1.1",
  "550 5.1.1 The email account that you tried to reach does not exist",
);

const DELIVERED: OnCallMethodPage = {
  status: UserNotificationStatus.Sent,
  statusMessage: getProviderDeliveryStatusMessage({
    status: "Delivered",
    messageId: "SM0124",
  }),
};

function undeliveredSms(
  pages: Array<OnCallMethodPage>,
): ReturnType<typeof getOnCallMethodUndelivered> {
  return getOnCallMethodUndelivered({
    methodType: ReadinessMethodType.SMS,
    pages: pages,
  });
}

describe("a page that failed for a reason that is the recipient's", () => {
  test("an SMS the carrier reported undelivered with a code of the number", () => {
    for (const code of ["30003", "30004", "30005", "30006"]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.SMS,
          page: smsReport(code),
        }),
      ).toBe(code);
    }
  });

  test("an SMS Twilio refused as it was sent, by the code its log kept: a recipient who replied STOP, a number that is not a mobile", () => {
    for (const code of ["21610", "21614", "21211", "21408"]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.SMS,
          page: smsRefused(code),
        }),
      ).toBe(code);
    }
  });

  test("a WhatsApp message Meta could not deliver to the number", () => {
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.WhatsApp,
        page: whatsAppReport("Message undeliverable (code 131026)"),
      }),
    ).toBe("131026");
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.WhatsApp,
        page: whatsAppReport(
          "Re-engagement message (code 131047): More than 24 hours have passed",
        ),
      }),
    ).toBe("131047");
  });

  test("an email the recipient's mail server refused for good, for a reason that is the address's (#13086)", () => {
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: MAILBOX_GONE,
      }),
    ).toBe("550 5.1.1");
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: emailBounce(
          "5.2.2",
          "552 5.2.2 The email account that you tried to reach is over quota",
        ),
      }),
    ).toBe("552 5.2.2");
    // An answer with no enhanced code, by its reply code.
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: emailBounce(
          "550",
          "550 Requested action not taken: no such user",
        ),
      }),
    ).toBe("550");
  });

  test("never an email refused as spam or for its sender, a bounce with no code, or one that is not a bounce", () => {
    for (const page of [
      emailBounce("5.7.1", "550 5.7.1 Message rejected as spam"),
      emailBounce("5.7.26", "550 5.7.26 Unauthenticated email is not accepted"),
      emailBounce(undefined, "The server was unable to deliver your message"),
      emailBounce(undefined, undefined),
      // Refused as it was sent: the mail service's words, no report.
      {
        status: UserNotificationStatus.Error,
        statusMessage: "550 5.1.1 <ana@acme.test>: Recipient address rejected",
      },
      // Sent, and not reported bounced.
      { status: UserNotificationStatus.Sent, statusMessage: "Email sent." },
      { ...MAILBOX_GONE, status: UserNotificationStatus.Acknowledged },
    ]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.Email,
          page: page,
        }),
      ).toBeNull();
    }

    // A carrier's code is never an address's.
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: smsReport("30003"),
      }),
    ).toBeNull();
  });

  test("never a failure of the account or the sending number, one the carrier did not explain, or one with no code", () => {
    for (const page of [
      smsReport("30034"),
      smsReport("30007"),
      smsReport("30008"),
      smsRefused("20003"),
      smsRefused(null),
      smsRefused("500"),
      {
        status: UserNotificationStatus.Error,
        statusMessage: "SMS is turned off for this project.",
      },
    ]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.SMS,
          page: page,
        }),
      ).toBeNull();
    }

    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.WhatsApp,
        page: whatsAppReport("Business account locked (code 131031)"),
      }),
    ).toBeNull();
  });

  test("never the stuck check's verdict, nor a page that may have arrived", () => {
    for (const page of [
      {
        status: UserNotificationStatus.Error,
        statusMessage: getStuckNotificationStatusMessage(10),
        sendErrorCode: "30003",
      },
      DELIVERED,
      { ...smsReport("30003"), status: UserNotificationStatus.Sent },
      { ...smsReport("30003"), status: UserNotificationStatus.Acknowledged },
    ]) {
      expect(
        getOnCallMethodPageRecipientCode({
          methodType: ReadinessMethodType.SMS,
          page: page,
        }),
      ).toBeNull();
    }
  });
});

describe("a method that no longer gets its person's pages", () => {
  test("its last 3 SMS were all undelivered, with the number's codes, each named once, the latest first", () => {
    expect(ON_CALL_METHOD_FAILED_PAGE_COUNT).toBe(3);
    expect(
      undeliveredSms([
        smsReport("30005"),
        smsReport("30003"),
        smsReport("30005"),
      ]),
    ).toEqual({ pageCount: 3, codes: ["30005", "30003"] });
    expect(
      undeliveredSms([
        smsRefused("21610"),
        smsRefused("21610"),
        smsReport("30003"),
      ]),
    ).toEqual({ pageCount: 3, codes: ["21610", "30003"] });
  });

  test("only its last 3 count: older pages that arrived do not save it", () => {
    expect(
      undeliveredSms([
        smsReport("30003"),
        smsReport("30003"),
        smsReport("30003"),
        DELIVERED,
        DELIVERED,
      ]),
    ).toEqual({ pageCount: 3, codes: ["30003"] });
  });

  test("a later page that was delivered makes it usable again", () => {
    expect(
      undeliveredSms([
        DELIVERED,
        smsReport("30003"),
        smsReport("30003"),
        smsReport("30003"),
      ]),
    ).toBeNull();
  });

  test("one of the last 3 that may have arrived, or failed for another reason, keeps it usable", () => {
    expect(
      undeliveredSms([smsReport("30003"), DELIVERED, smsReport("30003")]),
    ).toBeNull();
    expect(
      undeliveredSms([
        smsReport("30003"),
        smsReport("30034"),
        smsReport("30003"),
      ]),
    ).toBeNull();
    expect(
      undeliveredSms([
        smsReport("30003"),
        {
          status: UserNotificationStatus.Error,
          statusMessage: getStuckNotificationStatusMessage(10),
        },
        smsReport("30003"),
      ]),
    ).toBeNull();
  });

  test("fewer than 3 pages is too few to say", () => {
    expect(undeliveredSms([])).toBeNull();
    expect(undeliveredSms([smsReport("30003"), smsReport("30003")])).toBeNull();
  });

  test("a page still being sent, or one that never went out, is not one of the last 3", () => {
    expect(
      undeliveredSms([
        { status: UserNotificationStatus.Sending },
        { status: UserNotificationStatus.Skipped },
        smsReport("30003"),
        smsReport("30003"),
        smsReport("30003"),
      ]),
    ).toEqual({ pageCount: 3, codes: ["30003"] });
  });

  test("an email address whose last 3 emails bounced, for the address's reasons (#13086)", () => {
    expect(isOnCallMethodDeliveryJudged(ReadinessMethodType.Email)).toBe(true);
    expect(
      getOnCallMethodUndelivered({
        methodType: ReadinessMethodType.Email,
        pages: [MAILBOX_GONE, MAILBOX_GONE, MAILBOX_GONE],
      }),
    ).toEqual({ pageCount: 3, codes: ["550 5.1.1"] });

    // One that went and was not reported bounced keeps it usable.
    expect(
      getOnCallMethodUndelivered({
        methodType: ReadinessMethodType.Email,
        pages: [
          MAILBOX_GONE,
          {
            status: UserNotificationStatus.Sent,
            statusMessage: "Email sent.",
          },
          MAILBOX_GONE,
        ],
      }),
    ).toBeNull();
  });

  test("calls and push notifications are not judged here", () => {
    expect(isOnCallMethodDeliveryJudged(ReadinessMethodType.SMS)).toBe(true);
    expect(isOnCallMethodDeliveryJudged(ReadinessMethodType.WhatsApp)).toBe(
      true,
    );

    for (const methodType of [
      ReadinessMethodType.Call,
      ReadinessMethodType.Push,
      ReadinessMethodType.Telegram,
    ]) {
      expect(isOnCallMethodDeliveryJudged(methodType)).toBe(false);
      expect(
        getOnCallMethodUndelivered({
          methodType: methodType,
          pages: [
            { status: UserNotificationStatus.Error },
            { status: UserNotificationStatus.Error },
            { status: UserNotificationStatus.Error },
          ],
        }),
      ).toBeNull();
    }
  });
});

describe("what readiness says of it", () => {
  test("names the method by its mask, the code, and what the code means", () => {
    expect(
      getOnCallMethodUndeliveredReason({
        methodType: ReadinessMethodType.SMS,
        maskedIdentifier: "+1 •••• 4821",
        undelivered: { pageCount: 3, codes: ["30003"] },
      }),
    ).toBe(
      "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30003: The phone is off or out of reach)",
    );
  });

  test("several codes are listed, without what each means", () => {
    expect(
      getOnCallMethodUndeliveredReason({
        methodType: ReadinessMethodType.SMS,
        maskedIdentifier: "+1 •••• 4821",
        undelivered: { pageCount: 3, codes: ["30005", "30003"] },
      }),
    ).toBe(
      "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio errors 30005, 30003)",
    );
  });

  test("a WhatsApp number's, in Meta's codes", () => {
    expect(
      getOnCallMethodUndeliveredReason({
        methodType: ReadinessMethodType.WhatsApp,
        maskedIdentifier: "+44 •••• 0199",
        undelivered: { pageCount: 3, codes: ["131026"] },
      }),
    ).toBe(
      "The last 3 WhatsApp messages to +44 •••• 0199 were not delivered (Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp)",
    );
  });

  test("an email address's, in SMTP's codes (#13086)", () => {
    expect(
      getOnCallMethodUndeliveredReason({
        methodType: ReadinessMethodType.Email,
        maskedIdentifier: "a•••@acme.test",
        undelivered: { pageCount: 3, codes: ["550 5.1.1"] },
      }),
    ).toBe(
      "The last 3 emails to a•••@acme.test were not delivered (SMTP error 550 5.1.1: The mailbox does not exist)",
    );
    expect(
      getOnCallMethodUndeliveredReason({
        methodType: ReadinessMethodType.Email,
        maskedIdentifier: "a•••@acme.test",
        undelivered: { pageCount: 3, codes: ["550 5.1.1", "552 5.2.2"] },
      }),
    ).toBe(
      "The last 3 emails to a•••@acme.test were not delivered (SMTP errors 550 5.1.1, 552 5.2.2)",
    );
  });

  test("the first reason of somebody nothing reaches for it", () => {
    expect(ON_CALL_METHODS_UNDELIVERED_READINESS_REASON).toBe(
      "Their recent pages were not delivered - cannot be reached",
    );
  });
});

describe("a responder's usable methods, as delivery leaves them", () => {
  const SMS: OnCallReadinessMethodRef = {
    methodId: "AAAAAAAA-0000-4000-8000-000000000001",
    methodType: ReadinessMethodType.SMS,
    maskedIdentifier: "+1 •••• 4821",
  };
  const EMAIL: OnCallReadinessMethodRef = {
    methodId: "aaaaaaaa-0000-4000-8000-000000000002",
    methodType: ReadinessMethodType.Email,
    maskedIdentifier: "a•••@example.com",
  };

  test("splits them into those still getting their pages, and a sentence for each that is not, by the method's id in any case", () => {
    expect(
      getOnCallMethodsByDelivery({
        usableMethods: [SMS, EMAIL],
        undeliveredByMethodId: new Map([
          [
            "aaaaaaaa-0000-4000-8000-000000000001",
            { pageCount: 3, codes: ["30003"] },
          ],
        ]),
      }),
    ).toEqual({
      reachingMethods: [EMAIL],
      undeliveredMethods: [SMS],
      undeliveredReasons: [
        "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30003: The phone is off or out of reach)",
      ],
    });
  });

  test("nothing read of their pages leaves every method reaching them", () => {
    expect(getOnCallMethodsByDelivery({ usableMethods: [SMS, EMAIL] })).toEqual(
      {
        reachingMethods: [SMS, EMAIL],
        undeliveredMethods: [],
        undeliveredReasons: [],
      },
    );
  });
});
