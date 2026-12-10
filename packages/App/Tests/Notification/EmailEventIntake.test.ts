import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { EmailEventSecrets } from "../../FeatureSet/Notification/Config";
import AmazonSnsSignature from "../../FeatureSet/Notification/Services/EmailEvents/AmazonSnsSignature";
import EmailEventIntake, {
  EmailEventIntakeResult,
} from "../../FeatureSet/Notification/Services/EmailEvents/EmailEventIntake";
import EmailEventReader, {
  EmailDeliveryEvent,
} from "../../FeatureSet/Notification/Services/EmailEvents/EmailEventReader";
import EmailEventSignatures, {
  EmailEventVerification,
  SENDGRID_SIGNATURE_HEADER,
  SENDGRID_TIMESTAMP_HEADER,
} from "../../FeatureSet/Notification/Services/EmailEvents/EmailEventSignatures";
import StandardWebhookSignature from "Common/Server/Utils/Webhook/StandardWebhookSignature";
import {
  EmailEventKind,
  EmailEventProvider,
  getEmailEventsUrl,
  isEmailEventProvider,
} from "Common/Types/Email/EmailEvents";
import { JSONObject } from "Common/Types/JSON";
import crypto from "crypto";

/*
 * A MAIL SERVICE'S EVENTS, TAKEN OR REFUSED (#12950).
 *
 * Each mail service signs its events its own way (EmailEventSignatures,
 * AmazonSnsSignature): a post that is not signed with what Settings >
 * Emails saved is refused before its body is read, and every post of a
 * mail service with nothing saved is refused. What a signed post says is
 * read for the email it is of: delivered, bounced for good, marked as
 * spam - never a soft bounce, which the mail service tries again
 * (EmailEventReader).
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
    },
  };
});

const NOTHING_SAVED: EmailEventSecrets = {
  sendgridVerificationKey: null,
  mailgunSigningKey: null,
  postmarkUsername: null,
  postmarkPassword: null,
  resendSigningSecret: null,
  amazonSesTopicArns: null,
};

/*
 * SendGrid's key pair: SendGrid keeps the private key, and shows the public one.
 * A key pair, as crypto.generateKeyPairSync makes one.
 */
interface KeyPair {
  publicKey: crypto.KeyObject;
  privateKey: crypto.KeyObject;
}

const SENDGRID_KEYS: KeyPair = crypto.generateKeyPairSync("ec", {
  namedCurve: "prime256v1",
});
const SENDGRID_VERIFICATION_KEY: string = SENDGRID_KEYS.publicKey
  .export({ format: "der", type: "spki" })
  .toString("base64");

const MAILGUN_SIGNING_KEY: string = "key-0123456789abcdef0123456789abcdef";
const RESEND_SECRET: string = `whsec_${Buffer.from("resend-signing-secret-of-32-bytes!").toString("base64")}`;

const TOPIC_ARN: string = "arn:aws:sns:us-east-1:123456789012:ses-events";
const SNS_CERT_URL: string =
  "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem";
const SNS_KEYS: KeyPair = crypto.generateKeyPairSync("rsa", {
  modulusLength: 2048,
});
const SNS_PUBLIC_PEM: string = SNS_KEYS.publicKey
  .export({ format: "pem", type: "spki" })
  .toString();

const SAVED: EmailEventSecrets = {
  sendgridVerificationKey: SENDGRID_VERIFICATION_KEY,
  mailgunSigningKey: MAILGUN_SIGNING_KEY,
  postmarkUsername: "oneuptime",
  postmarkPassword: "a-long-random-password",
  resendSigningSecret: RESEND_SECRET,
  amazonSesTopicArns: TOPIC_ARN,
};

const SENDGRID_BOUNCE: string = JSON.stringify([
  {
    email: "gone@example.test",
    event: "bounce",
    type: "bounce",
    status: "5.1.1",
    reason:
      "550 5.1.1 The email account that you tried to reach does not exist.",
    timestamp: 1733300000,
    sg_message_id: "14c5d75ce93dfd64b469.filter0001.16648.5515E0B88.0",
    "smtp-id": "<14c5d75ce93.dfd.64b469@ismtpd-555>",
  },
  {
    email: "full@example.test",
    event: "bounce",
    type: "blocked",
    reason: "452 4.2.2 Mailbox full",
    sg_message_id: "24c5d75ce93dfd64b469.filter0001.16648.5515E0B88.0",
  },
  {
    email: "open@example.test",
    event: "open",
    sg_message_id: "34c5d75ce93dfd64b469.filter0001.16648.5515E0B88.0",
  },
]);

function signSendGrid(body: string, timestamp: string): string {
  return crypto
    .sign(
      "sha256",
      Buffer.from(`${timestamp}${body}`, "utf8"),
      SENDGRID_KEYS.privateKey,
    )
    .toString("base64");
}

function signedSnsMessage(fields: JSONObject): JSONObject {
  const message: JSONObject = {
    TopicArn: TOPIC_ARN,
    MessageId: "9f1c1a39-0000-4000-8000-000000000001",
    Timestamp: "2026-12-05T10:00:00.000Z",
    SignatureVersion: "2",
    SigningCertURL: SNS_CERT_URL,
    ...fields,
  };
  const text: string = AmazonSnsSignature.getStringToSign(message) as string;

  message["Signature"] = crypto
    .sign("sha256", Buffer.from(text, "utf8"), SNS_KEYS.privateKey)
    .toString("base64");

  return message;
}

const readSnsCertificate: (url: string) => Promise<string> = async (
  url: string,
): Promise<string> => {
  if (url !== SNS_CERT_URL) {
    throw new Error(`Not the certificate: ${url}`);
  }

  return SNS_PUBLIC_PEM;
};

afterEach(() => {
  AmazonSnsSignature.clearCertificates();
});

describe("the addresses a mail service posts to", () => {
  test("one for each mail service, under the Notification API", () => {
    expect(
      getEmailEventsUrl(
        "https://oneuptime.example.com/api/",
        EmailEventProvider.SendGrid,
      ),
    ).toBe(
      "https://oneuptime.example.com/api/notification/email/events/sendgrid",
    );
    expect(isEmailEventProvider("amazon-ses")).toBe(true);
    expect(isEmailEventProvider("smtp")).toBe(false);
  });
});

describe("refused before the body is read", () => {
  test("a mail service with nothing saved has every post refused (403)", async () => {
    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.SendGrid,
        headers: {},
        rawBody: SENDGRID_BOUNCE,
        body: JSON.parse(SENDGRID_BOUNCE),
      },
      NOTHING_SAVED,
    );

    expect(result.httpStatus).toBe(403);
    expect(result.events).toEqual([]);
  });

  test("an unsigned SendGrid post is refused (401)", async () => {
    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.SendGrid,
        headers: {},
        rawBody: SENDGRID_BOUNCE,
        body: JSON.parse(SENDGRID_BOUNCE),
      },
      SAVED,
    );

    expect(result.httpStatus).toBe(401);
    expect(result.refusal).toContain("not signed");
    expect(result.events).toEqual([]);
  });

  test("a SendGrid post signed by another key, or changed after it was signed, is refused (401)", async () => {
    const timestamp: string = "1733300000";
    const other: KeyPair = crypto.generateKeyPairSync("ec", {
      namedCurve: "prime256v1",
    });
    const forged: string = crypto
      .sign(
        "sha256",
        Buffer.from(`${timestamp}${SENDGRID_BOUNCE}`, "utf8"),
        other.privateKey,
      )
      .toString("base64");

    for (const post of [
      { signature: forged, body: SENDGRID_BOUNCE },
      {
        signature: signSendGrid(SENDGRID_BOUNCE, timestamp),
        body: SENDGRID_BOUNCE.replace("gone@", "else@"),
      },
    ]) {
      const result: EmailEventIntakeResult = await EmailEventIntake.take(
        {
          provider: EmailEventProvider.SendGrid,
          headers: {
            [SENDGRID_SIGNATURE_HEADER]: post.signature,
            [SENDGRID_TIMESTAMP_HEADER]: timestamp,
          },
          rawBody: post.body,
          body: JSON.parse(post.body),
        },
        SAVED,
      );

      expect(result.httpStatus).toBe(401);
      expect(result.events).toEqual([]);
    }
  });

  test("Mailgun's, Postmark's and Resend's posts signed with anything else are refused", async () => {
    const mailgunBody: JSONObject = {
      signature: {
        timestamp: "1733300000",
        token: "a".repeat(50),
        signature: "0".repeat(64),
      },
      "event-data": { event: "delivered", recipient: "a@example.test" },
    };

    const mailgun: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Mailgun,
        headers: {},
        rawBody: JSON.stringify(mailgunBody),
        body: mailgunBody,
      },
      SAVED,
    );

    const postmark: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Postmark,
        headers: {
          authorization: `Basic ${Buffer.from("oneuptime:guess").toString("base64")}`,
        },
        rawBody: "{}",
        body: {},
      },
      SAVED,
    );

    const resend: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Resend,
        headers: {
          "svix-id": "msg_1",
          "svix-timestamp": String(Math.floor(Date.now() / 1000)),
          "svix-signature": "v1,bm90IGl0",
        },
        rawBody: "{}",
        body: {},
      },
      SAVED,
    );

    expect([
      mailgun.httpStatus,
      postmark.httpStatus,
      resend.httpStatus,
    ]).toEqual([401, 401, 401]);
  });

  test("an SNS message from a topic that is not saved, or not signed by AWS's key, is refused", async () => {
    const otherTopic: JSONObject = signedSnsMessage({
      Type: "Notification",
      Message: "{}",
      TopicArn: "arn:aws:sns:us-east-1:999999999999:someone-elses",
    });

    const forged: JSONObject = {
      ...signedSnsMessage({ Type: "Notification", Message: "{}" }),
      Message: '{"notificationType":"Complaint"}',
    };

    for (const message of [otherTopic, forged]) {
      const result: EmailEventIntakeResult = await EmailEventIntake.take(
        {
          provider: EmailEventProvider.AmazonSes,
          headers: {},
          rawBody: JSON.stringify(message),
          body: message,
          readUrl: readSnsCertificate,
        },
        SAVED,
      );

      expect(result.httpStatus).toBe(401);
    }
  });
});

describe("taken, and read for what it says", () => {
  test("a signed SendGrid bounce names its email by the X-Message-Id SendGrid answered the send with", async () => {
    const timestamp: string = "1733300000";

    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.SendGrid,
        headers: {
          [SENDGRID_SIGNATURE_HEADER]: signSendGrid(SENDGRID_BOUNCE, timestamp),
          [SENDGRID_TIMESTAMP_HEADER]: timestamp,
        },
        rawBody: SENDGRID_BOUNCE,
        body: JSON.parse(SENDGRID_BOUNCE),
      },
      SAVED,
    );

    expect(result.httpStatus).toBe(200);
    // The blocked one SendGrid tries again, and the open says nothing of delivery.
    expect(result.events).toEqual([
      {
        provider: EmailEventProvider.SendGrid,
        kind: EmailEventKind.HardBounce,
        messageIds: [
          "14c5d75ce93dfd64b469",
          "14c5d75ce93.dfd.64b469@ismtpd-555",
        ],
        recipient: "gone@example.test",
        detail:
          "550 5.1.1 The email account that you tried to reach does not exist.",
        code: "5.1.1",
        at: new Date(1733300000 * 1000),
      },
    ]);
  });

  test("a signed Mailgun failure of permanent severity, and not a temporary one", async () => {
    const event: (severity: string) => JSONObject = (
      severity: string,
    ): JSONObject => {
      const timestamp: string = "1733300000";
      const token: string = crypto.randomBytes(25).toString("hex");

      return {
        signature: {
          timestamp: timestamp,
          token: token,
          signature: crypto
            .createHmac("sha256", MAILGUN_SIGNING_KEY)
            .update(`${timestamp}${token}`)
            .digest("hex"),
        },
        "event-data": {
          event: "failed",
          severity: severity,
          recipient: "gone@example.test",
          timestamp: 1733300000.5,
          message: {
            headers: { "message-id": "20250101000000.fake@mg.example.test" },
          },
          "delivery-status": {
            code: 550,
            "enhanced-code": "5.1.1",
            message: "No such user",
          },
        },
      };
    };

    const permanent: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Mailgun,
        headers: {},
        rawBody: "",
        body: event("permanent"),
      },
      SAVED,
    );
    const temporary: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Mailgun,
        headers: {},
        rawBody: "",
        body: event("temporary"),
      },
      SAVED,
    );

    expect(permanent.httpStatus).toBe(200);
    expect(permanent.events).toHaveLength(1);
    expect(permanent.events[0]).toMatchObject({
      kind: EmailEventKind.HardBounce,
      messageIds: ["20250101000000.fake@mg.example.test"],
      recipient: "gone@example.test",
      code: "5.1.1",
    });
    expect(temporary.httpStatus).toBe(200);
    expect(temporary.events).toEqual([]);
  });

  test("Postmark's spam complaint, with the basic auth saved", async () => {
    const body: JSONObject = {
      RecordType: "SpamComplaint",
      MessageID: "b7bc2f4a-e38e-4336-af7d-e6c392c2f817",
      Email: "annoyed@example.test",
      BouncedAt: "2026-12-05T10:00:00Z",
    };

    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Postmark,
        headers: {
          authorization: `Basic ${Buffer.from("oneuptime:a-long-random-password").toString("base64")}`,
        },
        rawBody: JSON.stringify(body),
        body: body,
      },
      SAVED,
    );

    expect(result.httpStatus).toBe(200);
    expect(result.events[0]).toMatchObject({
      kind: EmailEventKind.Complaint,
      messageIds: ["b7bc2f4a-e38e-4336-af7d-e6c392c2f817"],
      recipient: "annoyed@example.test",
    });
  });

  test("Resend's delivery, signed by Svix", async () => {
    const body: string = JSON.stringify({
      type: "email.delivered",
      created_at: "2026-12-05T10:00:00.000Z",
      data: {
        email_id: "49a3999c-0ce1-4ea6-ab68-afcd6dc2e794",
        to: ["oncall@example.test"],
      },
    });
    const timestamp: string = String(Math.floor(Date.now() / 1000));

    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.Resend,
        headers: {
          "svix-id": "msg_1",
          "svix-timestamp": timestamp,
          "svix-signature": StandardWebhookSignature.sign({
            secret: RESEND_SECRET,
            messageId: "msg_1",
            timestamp: timestamp,
            body: body,
          }),
        },
        rawBody: body,
        body: JSON.parse(body),
      },
      SAVED,
    );

    expect(result.httpStatus).toBe(200);
    expect(result.events[0]).toMatchObject({
      kind: EmailEventKind.Delivered,
      messageIds: ["49a3999c-0ce1-4ea6-ab68-afcd6dc2e794"],
      recipient: "oncall@example.test",
      detail: null,
      code: null,
    });
  });

  test("an Amazon SES bounce through a saved SNS topic: Permanent only", async () => {
    const bounce: (bounceType: string) => JSONObject = (
      bounceType: string,
    ): JSONObject => {
      return signedSnsMessage({
        Type: "Notification",
        Message: JSON.stringify({
          notificationType: "Bounce",
          bounce: {
            bounceType: bounceType,
            bounceSubType: "General",
            bouncedRecipients: [
              {
                emailAddress: "gone@example.test",
                status: "5.1.1",
                diagnosticCode: "smtp; 550 5.1.1 user unknown",
              },
            ],
            timestamp: "2026-12-05T10:00:00.000Z",
          },
          mail: {
            messageId: "0100018f-abc-000000",
            destination: ["gone@example.test"],
          },
        }),
      });
    };

    const permanent: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.AmazonSes,
        headers: {},
        rawBody: "",
        body: bounce("Permanent"),
        readUrl: readSnsCertificate,
      },
      SAVED,
    );
    const transient: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.AmazonSes,
        headers: {},
        rawBody: "",
        body: bounce("Transient"),
        readUrl: readSnsCertificate,
      },
      SAVED,
    );

    expect(permanent.httpStatus).toBe(200);
    expect(permanent.events).toEqual([
      {
        provider: EmailEventProvider.AmazonSes,
        kind: EmailEventKind.HardBounce,
        messageIds: ["0100018f-abc-000000"],
        recipient: "gone@example.test",
        detail: "smtp; 550 5.1.1 user unknown",
        code: "5.1.1",
        at: new Date("2026-12-05T10:00:00.000Z"),
      },
    ]);
    expect(transient.events).toEqual([]);
  });

  test("SNS's subscription confirmation is checked, then confirmed at SNS's own address", async () => {
    const subscribeUrl: string = `https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=${encodeURIComponent(TOPIC_ARN)}&Token=2336412f37fb687f5d51e6e2425c464de`;
    const opened: Array<string> = [];

    const result: EmailEventIntakeResult = await EmailEventIntake.take(
      {
        provider: EmailEventProvider.AmazonSes,
        headers: {},
        rawBody: "",
        body: signedSnsMessage({
          Type: "SubscriptionConfirmation",
          Message: "You have chosen to subscribe to the topic.",
          SubscribeURL: subscribeUrl,
          Token: "2336412f37fb687f5d51e6e2425c464de",
        }),
        readUrl: async (url: string): Promise<string> => {
          if (url === SNS_CERT_URL) {
            return SNS_PUBLIC_PEM;
          }

          opened.push(url);
          return "<ConfirmSubscriptionResponse/>";
        },
      },
      SAVED,
    );

    expect(result.httpStatus).toBe(200);
    expect(opened).toEqual([subscribeUrl]);
    expect(
      AmazonSnsSignature.isSubscribeUrl(
        "https://evil.example.test/?Action=ConfirmSubscription",
        TOPIC_ARN,
      ),
    ).toBe(false);
  });
});

describe("what each mail service's events say", () => {
  test("SendGrid: delivered and spam reports too", () => {
    const events: Array<EmailDeliveryEvent> = EmailEventReader.readSendGrid([
      { event: "delivered", email: "a@example.test", sg_message_id: "id1.f" },
      { event: "spamreport", email: "b@example.test", sg_message_id: "id2.f" },
      { event: "dropped", email: "c@example.test", sg_message_id: "id3.f" },
    ]);

    expect(
      events.map((event: EmailDeliveryEvent): string => {
        return `${event.kind} ${event.messageIds[0]}`;
      }),
    ).toEqual(["delivered id1", "complaint id2"]);
  });

  test("Postmark: a hard bounce and a bad address, never a soft bounce", () => {
    const read: Array<number> = [
      "HardBounce",
      "BadEmailAddress",
      "SoftBounce",
    ].map((type: string): number => {
      return EmailEventReader.readPostmark({
        RecordType: "Bounce",
        Type: type,
        MessageID: "m1",
        Email: "a@example.test",
      }).length;
    });

    expect(read).toEqual([1, 1, 0]);
  });

  test("an event that names neither its email nor its recipient says nothing", () => {
    expect(
      EmailEventReader.readResend({ type: "email.bounced", data: {} }),
    ).toEqual([]);
  });

  test("a Mailgun signature over another token is refused", () => {
    expect(
      EmailEventSignatures.verifyMailgun({
        signingKey: MAILGUN_SIGNING_KEY,
        body: {
          signature: {
            timestamp: "1",
            token: "t",
            signature: crypto
              .createHmac("sha256", MAILGUN_SIGNING_KEY)
              .update("1other")
              .digest("hex"),
          },
        },
      }).verified,
    ).toBe(false);
  });

  test("Resend verification accepts valid svix-* and webhook-* headers and refuses every failure with Resend or sender-neutral wording", () => {
    const rawBody: string = '{"type":"email.delivered"}';
    const now: Date = new Date("2026-12-10T10:00:00Z");
    const timestamp: string = String(Math.floor(now.getTime() / 1000));
    const validSignature: string = StandardWebhookSignature.sign({
      secret: RESEND_SECRET,
      messageId: "msg_resend_1",
      timestamp,
      body: rawBody,
    });

    expect(
      EmailEventSignatures.verifyResend({
        signingSecret: RESEND_SECRET,
        headers: {
          "svix-id": "msg_resend_1",
          "svix-timestamp": timestamp,
          "svix-signature": validSignature,
        },
        rawBody,
        now,
      }),
    ).toEqual({ verified: true });

    expect(
      EmailEventSignatures.verifyResend({
        signingSecret: RESEND_SECRET,
        headers: {
          "webhook-id": "msg_resend_1",
          "webhook-timestamp": timestamp,
          "webhook-signature": validSignature,
        },
        rawBody,
        now,
      }),
    ).toEqual({ verified: true });

    const failures: Array<{
      result: EmailEventVerification;
      expectedMessage: string;
    }> = [
      {
        result: EmailEventSignatures.verifyResend({
          signingSecret: RESEND_SECRET,
          headers: {
            "svix-id": "msg_resend_1",
            "svix-timestamp": timestamp,
            "svix-signature": "v1,bm90IGl0",
          },
          rawBody,
          now,
        }),
        expectedMessage:
          "The event's signature does not match the Resend signing secret saved under Settings > Emails.",
      },
      {
        result: EmailEventSignatures.verifyResend({
          signingSecret: "not-a-whsec-secret",
          headers: {
            "svix-id": "msg_resend_1",
            "svix-timestamp": timestamp,
            "svix-signature": validSignature,
          },
          rawBody,
          now,
        }),
        expectedMessage:
          'The Resend signing secret saved under Settings > Emails is not one: it starts with "whsec_". Copy it again from the webhook in Resend.',
      },
      {
        result: EmailEventSignatures.verifyResend({
          signingSecret: RESEND_SECRET,
          headers: {},
          rawBody,
          now,
        }),
        expectedMessage:
          "The request has no webhook signature. Its svix-id, svix-timestamp and svix-signature headers are missing.",
      },
      {
        result: EmailEventSignatures.verifyResend({
          signingSecret: RESEND_SECRET,
          headers: {
            "svix-id": "msg_resend_1",
            "svix-timestamp": "not-seconds",
            "svix-signature": validSignature,
          },
          rawBody,
          now,
        }),
        expectedMessage:
          "The request's signature timestamp is not a number of seconds.",
      },
      {
        result: EmailEventSignatures.verifyResend({
          signingSecret: RESEND_SECRET,
          headers: {
            "svix-id": "msg_resend_1",
            "svix-timestamp": timestamp,
            "svix-signature": validSignature,
          },
          rawBody,
          now: new Date(now.getTime() + 10 * 60 * 1000),
        }),
        expectedMessage:
          "The request was signed more than five minutes from now. Check that this server's clock is right; a replayed request is refused this way too.",
      },
    ];

    for (const failure of failures) {
      expect(failure.result).toEqual({
        verified: false,
        message: failure.expectedMessage,
      });

      if (!failure.result.verified) {
        expect(failure.result.message).not.toMatch(/huntress/i);
      }
    }
  });
});
