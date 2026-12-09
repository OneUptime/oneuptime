import TelegramService from "../../FeatureSet/Notification/Services/TelegramService";
import WhatsAppService from "../../FeatureSet/Notification/Services/WhatsAppService";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import {
  ServerExtendedSendingChannel,
  ServerSendingFailureScope,
} from "Common/Types/ServerSending/ServerSendingStatus";
import TelegramMessage from "Common/Types/Telegram/TelegramMessage";
import WhatsAppMessage from "Common/Types/WhatsApp/WhatsAppMessage";
import { WhatsAppTemplateIds } from "Common/Types/WhatsApp/WhatsAppTemplates";
import API from "Common/Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHOSE A REFUSED WHATSAPP OR TELEGRAM MESSAGE IS (#12941).
 *
 * Every WhatsApp and Telegram message goes out through the server's own
 * account or bot, and tells ServerSendingOutcomes how it went. A refusal
 * used to say the server's channel was failing whoever it was for: one
 * person who blocked the bot, or who does not use WhatsApp, put the channel
 * in Failing until the next message went out. Now the provider's answer
 * says whose it is: that chat's or that number's, kept with it, or the
 * server's - a token refused, an account locked.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Notification/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Notification/Config",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    getTelegramConfig: jest
      .fn<() => Promise<{ botToken: string; botUsername: string }>>()
      .mockResolvedValue({
        botToken: "1234567890:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi",
        botUsername: "oneuptime_bot",
      }),
    getMetaWhatsAppConfig: jest
      .fn<
        () => Promise<{
          accessToken: string;
          phoneNumberId: string;
          apiVersion: string;
        }>
      >()
      .mockResolvedValue({
        accessToken: "meta-access-token",
        phoneNumberId: "1234567890",
        apiVersion: "v21.0",
      }),
  };
});

const CHAT_ID: string = "123456789";
const RECIPIENT: string = "+15555550123";

const outcomes: Array<ServerSendingOutcome> = [];

function telegramMessage(): TelegramMessage {
  return { to: CHAT_ID, body: "Incident #12: Checkout API is down" };
}

function whatsAppMessage(): WhatsAppMessage {
  return {
    to: new Phone(RECIPIENT),
    body: "",
    templateKey: WhatsAppTemplateIds.AlertCreated,
    templateVariables: {
      alert_number: "12",
      alert_title: "Checkout API is down",
      project_name: "Example project",
      acknowledge_url: "https://oneuptime.example.com/a",
      alert_link: "https://oneuptime.example.com/b",
    },
  } as WhatsAppMessage;
}

// The provider's refusal, as API.post answers it.
function refusal(statusCode: number, body: JSONObject): void {
  jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPErrorResponse(
        statusCode,
        body,
        {},
      ) as unknown as HTTPResponse<JSONObject>,
    );
}

beforeEach(() => {
  outcomes.length = 0;

  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      outcomes.push(outcome);
    },
  );
});

afterEach(() => {
  ServerSendingOutcomes.register(null);
  jest.restoreAllMocks();
});

async function sendTelegram(): Promise<void> {
  await TelegramService.sendTelegram(telegramMessage(), {}).catch(() => {
    // Thrown or not, the outcome is what is read here.
  });
}

async function sendWhatsApp(): Promise<void> {
  await WhatsAppService.sendWhatsApp(whatsAppMessage(), {}).catch(() => {
    // Thrown or not, the outcome is what is read here.
  });
}

describe("a Telegram message", () => {
  test("refused because the person blocked the bot (403): that chat's, kept with it, and Telegram still works", async () => {
    refusal(403, {
      ok: false,
      error_code: 403,
      description: "Forbidden: bot was blocked by the user",
    });

    await sendTelegram();

    expect(outcomes).toEqual([
      {
        channel: ServerExtendedSendingChannel.Telegram,
        succeeded: false,
        reason: "Forbidden: bot was blocked by the user",
        scope: ServerSendingFailureScope.Recipient,
        recipient: CHAT_ID,
      },
    ]);
  });

  test("refused because the chat is not found (400): that chat's", async () => {
    refusal(400, {
      ok: false,
      error_code: 400,
      description: "Bad Request: chat not found",
    });

    await sendTelegram();

    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({
      scope: ServerSendingFailureScope.Recipient,
      recipient: CHAT_ID,
    });
  });

  test("refused because Telegram does not accept the bot token (401): the server's", async () => {
    refusal(401, {
      ok: false,
      error_code: 401,
      description: "Unauthorized",
    });

    await sendTelegram();

    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({
      channel: ServerExtendedSendingChannel.Telegram,
      succeeded: false,
      reason: "Unauthorized",
      scope: ServerSendingFailureScope.Server,
    });
  });

  test("Telegram asking the bot to slow down (429): the server's only once it lasts", async () => {
    refusal(429, {
      ok: false,
      error_code: 429,
      description: "Too Many Requests: retry after 5",
    });

    await sendTelegram();

    expect(outcomes[0]).toMatchObject({
      scope: ServerSendingFailureScope.Throttled,
    });
  });

  test("a way to Telegram that failed says nothing of whose it is: the server's", async () => {
    jest.spyOn(API, "post").mockRejectedValue(new Error("socket hang up"));

    await sendTelegram();

    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({
      scope: ServerSendingFailureScope.Server,
    });
  });
});

describe("a WhatsApp message", () => {
  test("refused as undeliverable to the number (131026): that number's, kept with it, in OneUptime's words", async () => {
    refusal(400, {
      error: {
        message: "(#131026) Message undeliverable",
        code: 131026,
      },
    });

    await sendWhatsApp();

    expect(outcomes).toEqual([
      {
        channel: ServerExtendedSendingChannel.WhatsApp,
        succeeded: false,
        reason:
          "Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
        scope: ServerSendingFailureScope.Recipient,
        recipient: RECIPIENT,
      },
    ]);
  });

  test("refused because Meta does not accept the access token (190): the server's, in Meta's words", async () => {
    refusal(401, {
      error: {
        message: "Invalid OAuth access token - Cannot parse access token",
        type: "OAuthException",
        code: 190,
      },
    });

    await sendWhatsApp();

    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({
      channel: ServerExtendedSendingChannel.WhatsApp,
      succeeded: false,
      reason: "Invalid OAuth access token - Cannot parse access token",
      scope: ServerSendingFailureScope.Server,
    });
  });

  test("Meta asking the account to slow down (130429)", async () => {
    refusal(400, {
      error: { message: "Rate limit hit", code: 130429 },
    });

    await sendWhatsApp();

    expect(outcomes[0]).toMatchObject({
      scope: ServerSendingFailureScope.Throttled,
    });
  });
});
