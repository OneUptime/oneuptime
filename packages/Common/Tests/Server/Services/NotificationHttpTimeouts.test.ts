import CallService from "../../../Server/Services/CallService";
import MailService, {
  DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS,
} from "../../../Server/Services/MailService";
import SmsService from "../../../Server/Services/SmsService";
import TelegramService from "../../../Server/Services/TelegramService";
import WebhookService from "../../../Server/Services/WebhookService";
import WhatsAppService from "../../../Server/Services/WhatsAppService";
import SlackUtil from "../../../Server/Utils/Workspace/Slack/Slack";
import BlockedProjectNotifications from "../../../Server/Utils/Notification/BlockedProjectNotifications";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Phone from "../../../Types/Phone";
import API from "../../../Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

describe("Explicit HTTP timeouts on internal notification services and SlackUtil (#12031)", () => {
  let postSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    jest
      .spyOn(BlockedProjectNotifications, "getRefusal")
      .mockResolvedValue(null);

    postSpy = jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, { ok: true }, {}) as never,
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("MailService passes explicit default timeout and honors timeoutInMs override", async () => {
    await MailService.sendMail({
      toEmail: new Email("user@example.com"),
      subject: "Hello",
      body: "Body",
      vars: {},
    });

    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS,
          sameServerRedirectsOnly: true,
        }),
      }),
    );

    await MailService.sendMail(
      {
        toEmail: new Email("user@example.com"),
        subject: "Hello",
        body: "Body",
        vars: {},
      },
      { timeoutInMs: 12_000 },
    );

    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: 12_000,
          sameServerRedirectsOnly: true,
        }),
      }),
    );
  });

  test("SmsService, CallService, WhatsAppService, TelegramService, and WebhookService pass explicit timeouts", async () => {
    await SmsService.sendSms(
      { to: new Phone("+14155550100"), message: "Alert" },
      {},
    );
    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({ timeout: 30_000 }),
      }),
    );

    await CallService.makeCall(
      { to: new Phone("+14155550100"), data: [{ sayMessage: "Alert" }] },
      {},
    );
    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({ timeout: 30_000 }),
      }),
    );

    await WhatsAppService.sendWhatsAppMessage({
      to: new Phone("+14155550100"),
      body: "Alert",
    });
    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({ timeout: 30_000 }),
      }),
    );

    await TelegramService.sendTelegramMessage({
      to: "12345",
      body: "Alert",
    });
    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({ timeout: 30_000 }),
      }),
    );

    await WebhookService.sendWebhook({
      url: "https://hooks.example.com/test",
      eventType: "incident.created",
      payload: { id: "1" },
    });
    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({ timeout: 45_000 }),
      }),
    );
  });

  test("SlackUtil passes explicit SLACK_API_TIMEOUT_MS on Slack API requests", async () => {
    postSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ok: true,
          user: { name: "alice", profile: { display_name: "Alice" } },
        },
        {},
      ) as never,
    );

    await SlackUtil.getUserProfile({
      authToken: "xoxb-test-token",
      userId: "U12345",
    });

    expect(postSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: SlackUtil.SLACK_API_TIMEOUT_MS,
        }),
      }),
    );
  });
});
