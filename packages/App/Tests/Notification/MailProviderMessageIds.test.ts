import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import MailProviderMessageId, {
  MAX_PROVIDER_MESSAGE_ID_LENGTH,
} from "../../FeatureSet/Notification/Services/MailProviders/MailProviderMessageId";
import MailgunMailProvider from "../../FeatureSet/Notification/Services/MailProviders/MailgunMailProvider";
import PostmarkMailProvider from "../../FeatureSet/Notification/Services/MailProviders/PostmarkMailProvider";
import ResendMailProvider from "../../FeatureSet/Notification/Services/MailProviders/ResendMailProvider";
import SendGridMailProvider from "../../FeatureSet/Notification/Services/MailProviders/SendGridMailProvider";
import Email from "Common/Types/Email";
import EmailMessage from "Common/Types/Email/EmailMessage";
import EmailServer from "Common/Types/Email/EmailServer";
import MailTransportType from "Common/Types/Email/MailTransportType";
import ObjectID from "Common/Types/ObjectID";
import {
  FakeMailgun,
  FakePostmark,
  FakeResend,
  sendMailgunTo,
  sendPostmarkTo,
  sendResendTo,
  startFakeMailgun,
  startFakePostmark,
  startFakeResend,
} from "./Fixtures/FakeMailServices";

/*
 * THE ID EACH MAIL SERVICE GAVE AN EMAIL IT TOOK (#12950,
 * MailProviderMessageId).
 *
 * What the mail service's events name the email by, kept on its Email Log
 * row: Postmark's MessageID, Resend's id, Mailgun's Message-ID, SendGrid's
 * X-Message-Id, and an SMTP server's "queued as" - else the Message-ID the
 * email went with.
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

const KEY: string = "11111111-2222-4333-8444-555555555555";

function server(overrides: Partial<EmailServer>): EmailServer {
  return {
    id: ObjectID.generate(),
    transportType: MailTransportType.Postmark,
    username: undefined,
    password: undefined,
    fromEmail: new Email("alerts@example.test"),
    fromName: "Acme Alerts",
    apiKey: KEY,
    ...overrides,
  };
}

function mail(): EmailMessage {
  return {
    toEmail: new Email("oncall@example.test"),
    subject: "Incident #12 created",
    body: "<p>Checkout is down.</p>",
    vars: {},
  };
}

describe("an id as it is kept", () => {
  test("without the angle brackets a Message-ID is written in", () => {
    expect(
      MailProviderMessageId.normalize("<20250101000000.fake@mg.example.test>"),
    ).toBe("20250101000000.fake@mg.example.test");
  });

  test("nothing for what cannot be one: empty, spaced, too long, not text", () => {
    expect(MailProviderMessageId.normalize("")).toBeNull();
    expect(MailProviderMessageId.normalize("two words")).toBeNull();
    expect(
      MailProviderMessageId.normalize(
        "a".repeat(MAX_PROVIDER_MESSAGE_ID_LENGTH + 1),
      ),
    ).toBeNull();
    expect(MailProviderMessageId.normalize(42)).toBeNull();
  });

  test("a JSON answer's field, and nothing from an answer that is not JSON", () => {
    expect(
      MailProviderMessageId.fromJsonAnswer(
        JSON.stringify({ MessageId: "0100018f-abc" }),
        "MessageId",
      ),
    ).toBe("0100018f-abc");
    expect(
      MailProviderMessageId.fromJsonAnswer("<html>OK</html>", "id"),
    ).toBeNull();
    expect(
      MailProviderMessageId.fromJsonAnswer(JSON.stringify(["id"]), "id"),
    ).toBeNull();
  });

  test("an SMTP server's answer: its queue id, Amazon SES's id, else the Message-ID sent", () => {
    expect(
      MailProviderMessageId.fromSmtpAnswer({
        response: "250 Ok: queued as 4Bk7d3QxRZ6q",
        messageId: "<a@example.test>",
      }),
    ).toBe("4Bk7d3QxRZ6q");
    expect(
      MailProviderMessageId.fromSmtpAnswer({
        response:
          "250 Ok 0100018c4b2f7d6e-1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d-000000",
        messageId: "<a@example.test>",
      }),
    ).toBe("0100018c4b2f7d6e-1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d-000000");
    expect(
      MailProviderMessageId.fromSmtpAnswer({
        response: "250 2.0.0 OK",
        messageId: "<b@example.test>",
      }),
    ).toBe("b@example.test");
    expect(MailProviderMessageId.fromSmtpAnswer(null)).toBeNull();
  });

  test("SendGrid's X-Message-Id, from the headers its client answers with", () => {
    expect(
      SendGridMailProvider.readMessageId({
        statusCode: 202,
        body: {},
        headers: { "x-message-id": "14c5d75ce93dfd64b469" },
      } as never),
    ).toBe("14c5d75ce93dfd64b469");
    expect(SendGridMailProvider.readMessageId(undefined)).toBeNull();
  });
});

describe("each mail service's send answers its id", () => {
  let postmark: FakePostmark;
  let resend: FakeResend;
  let mailgun: FakeMailgun;

  beforeAll(async () => {
    postmark = await startFakePostmark(KEY);
    resend = await startFakeResend(KEY);
    mailgun = await startFakeMailgun({
      apiKey: KEY,
      domains: ["mg.example.test"],
    });
  });

  afterAll(async () => {
    await postmark.close();
    await resend.close();
    await mailgun.close();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("Postmark: its MessageID", async () => {
    sendPostmarkTo(postmark);

    await expect(
      new PostmarkMailProvider().send(mail(), server({}), {}),
    ).resolves.toBe("b7bc2f4a-e38e-4336-af7d-e6c392c2f817");
  });

  test("Resend: its id", async () => {
    sendResendTo(resend);

    await expect(
      new ResendMailProvider().send(
        mail(),
        server({ transportType: MailTransportType.Resend }),
        {},
      ),
    ).resolves.toBe("49a3999c-0ce1-4ea6-ab68-afcd6dc2e794");
  });

  test("Mailgun: the Message-ID it answers, without its angle brackets", async () => {
    sendMailgunTo(mailgun);

    const id: string | null = await new MailgunMailProvider().send(
      mail(),
      server({
        transportType: MailTransportType.Mailgun,
        mailgunDomain: "mg.example.test",
      }),
      {},
    );

    expect(id).toMatch(/^20250101000000\.fake@mg\.example\.test$/);
  });
});
