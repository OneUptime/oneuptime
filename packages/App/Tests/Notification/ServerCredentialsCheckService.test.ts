import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * THE SERVER'S OWN CREDENTIALS, CHECKED WITHOUT SENDING (#12949).
 *
 * On a quiet server a revoked Twilio auth token read "Working" until the
 * page that failed. The worker job now asks each channel's provider once
 * a day, and within five minutes of a save, with a read, and writes what
 * it found on the channel's health entry. The server's settings row is
 * stood in for (every write caught), and so are the providers: the tests
 * see the channels the Admin Dashboard shows, and every request made -
 * reads only, no SMS, call, email, push or chat message.
 */

let storedConfig: Record<string, unknown> | null = null;
const findOneById: Mock = jest.fn();
const writeServerSendingHealth: Mock = jest.fn();

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: (...args: Array<unknown>): unknown => {
        return findOneById(...args);
      },
      writeServerSendingHealth: (...args: Array<unknown>): unknown => {
        return writeServerSendingHealth(...args);
      },
      forgetServerSendingHealthOf: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
    },
    EXTERNAL_FAULT: {},
  };
});

// Twilio's client, which sends SMS and makes calls: never made.
jest.mock("twilio", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

jest.mock("../../FeatureSet/Notification/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Notification/Config",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    getTwilioConfig: jest.fn(),
    getEmailServerType: jest.fn(),
    getSendgridConfig: jest.fn(),
    getGlobalEmailProviderServer: jest.fn(),
    getGlobalSMTPConfig: jest.fn(),
    getMetaWhatsAppConfig: jest.fn(),
    getTelegramConfig: jest.fn(),
  };
});

import ServerCredentialsCheckService from "../../FeatureSet/Notification/Services/ServerCredentialsCheckService";
import MailService, {
  TransporterPool,
} from "../../FeatureSet/Notification/Services/MailService";
import TwilioHttpClient from "../../FeatureSet/Notification/Utils/TwilioHttpClient";
import {
  getEmailServerType,
  getGlobalEmailProviderServer,
  getMetaWhatsAppConfig,
  getTelegramConfig,
  getTwilioConfig,
} from "../../FeatureSet/Notification/Config";
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import OutboundFetch from "Common/Server/Utils/OutboundFetch";
import ServerSendingStatus, {
  ServerExtendedChannelHealthStatus,
} from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import Email from "Common/Types/Email";
import EmailServer from "Common/Types/Email/EmailServer";
import MailTransportType from "Common/Types/Email/MailTransportType";
import BadDataException from "Common/Types/Exception/BadDataException";
import Phone from "Common/Types/Phone";
import {
  ServerChannelStatus,
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingState,
} from "Common/Types/ServerSending/ServerSendingStatus";
import Twilio from "twilio";

const NOW: Date = new Date("2026-12-04T08:00:00.000Z");

const ACCOUNT_SID: string = "AC11111111111111111111111111111111";
const AUTH_TOKEN: string = "rotated-auth-token-0123456789";
const BOT_TOKEN: string = "1234567890:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi";

// The server's own Twilio account, saved in the Admin Dashboard.
const TWILIO_SET_UP: Record<string, unknown> = {
  twilioAccountSID: ACCOUNT_SID,
  twilioAuthToken: AUTH_TOKEN,
  twilioPrimaryPhoneNumber: new Phone("+14155550100"),
};

const SERVER_TWILIO: TwilioConfig = {
  accountSid: ACCOUNT_SID,
  authToken: AUTH_TOKEN,
  primaryPhoneNumber: new Phone("+14155550100"),
  secondaryPhoneNumbers: [],
};

const RESEND_SET_UP: Record<string, unknown> = {
  emailServerType: EmailServerType.Resend,
  resendApiKey: "re_key",
  resendFromEmail: "alerts@example.com",
};

const WHATSAPP_SET_UP: Record<string, unknown> = {
  metaWhatsAppAccessToken: "EAAG-access-token",
  metaWhatsAppPhoneNumberId: "106540352242922",
};

const TELEGRAM_SET_UP: Record<string, unknown> = {
  telegramBotToken: BOT_TOKEN,
};

interface CaughtRequest {
  method: string;
  url: string;
  body: unknown;
}

// Every request made of a provider: Twilio's, then every other.
let requests: Array<CaughtRequest> = [];

// What Twilio answers the account's read with.
let twilioAnswer: { statusCode: number; body: unknown } = {
  statusCode: 200,
  body: { status: "active" },
};

function minutesAfter(minutes: number): Date {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
}

function statusOf(channel: ServerSendingChannel): ServerChannelStatus {
  return ServerSendingStatus.getStatusFrom(
    storedConfig as unknown as GlobalConfig,
    channel,
  );
}

function extendedStatusOf(
  channel: ServerExtendedSendingChannel,
): ServerExtendedChannelHealthStatus {
  return ServerSendingStatus.getExtendedChannelStatusFrom(
    storedConfig as unknown as GlobalConfig,
    channel,
  );
}

beforeEach(() => {
  ServerSendingStatus.clearCache();
  storedConfig = null;
  requests = [];
  twilioAnswer = { statusCode: 200, body: { status: "active" } };

  findOneById.mockReset();
  writeServerSendingHealth.mockReset();

  findOneById.mockImplementation(async (): Promise<unknown> => {
    return storedConfig ? { ...storedConfig } : null;
  });

  writeServerSendingHealth.mockImplementation(
    async (health: unknown): Promise<void> => {
      storedConfig = {
        ...(storedConfig || {}),
        serverSendingHealth: JSON.parse(JSON.stringify(health)),
      };
    },
  );

  (getTwilioConfig as Mock<typeof getTwilioConfig>).mockResolvedValue(
    SERVER_TWILIO,
  );

  jest.spyOn(TwilioHttpClient, "create").mockReturnValue({
    request: async (options: Record<string, unknown>): Promise<unknown> => {
      requests.push({
        method: String(options["method"]),
        url: String(options["uri"]),
        body: options["data"],
      });

      return { ...twilioAnswer, headers: {} };
    },
  } as unknown as ReturnType<typeof TwilioHttpClient.create>);

  jest
    .spyOn(OutboundFetch, "fetch")
    .mockImplementation(
      async (
        url: string | globalThis.URL,
        init?: RequestInit | undefined,
      ): Promise<Response> => {
        requests.push({
          method: String(init?.method || "GET"),
          url: String(url),
          body: init?.body,
        });

        return new Response(JSON.stringify({ ok: true, data: [] }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a revoked Twilio auth token, and nothing sent", () => {
  beforeEach(() => {
    storedConfig = { ...TWILIO_SET_UP };
    twilioAnswer = {
      statusCode: 401,
      body: {
        code: 20003,
        message: "Authenticate",
        more_info: "https://www.twilio.com/docs/errors/20003",
        status: 401,
      },
    };
  });

  test("SMS and calls fail at the next run, in Twilio's 20003 words, and say when they were checked", async () => {
    // Before: set up, nothing sent - nothing said it would fail.
    expect(statusOf(ServerSendingChannel.SMS).state).toBe(
      ServerSendingState.Untested,
    );

    await ServerCredentialsCheckService.checkDue({ now: NOW });

    for (const channel of [
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
    ]) {
      expect(statusOf(channel)).toMatchObject({
        state: ServerSendingState.Failing,
        hasWorked: false,
        failingSince: NOW.toISOString(),
        lastFailure:
          "Twilio error 20003: Twilio did not accept the account's credentials.",
        credentialsCheckedAt: NOW.toISOString(),
        isCredentialsRefused: true,
      });
    }
  });

  test("one read of the account, for both: no SMS, no call", async () => {
    await ServerCredentialsCheckService.checkDue({ now: NOW });

    expect(requests).toEqual([
      {
        method: "get",
        url: `https://api.twilio.com/2010-04-01/Accounts/${ACCOUNT_SID}.json`,
        body: undefined,
      },
    ]);
    expect(Twilio).not.toHaveBeenCalled();
  });

  test("asked again an hour later, not before; a day later once the token is mended", async () => {
    await ServerCredentialsCheckService.checkDue({ now: NOW });
    await ServerCredentialsCheckService.checkDue({ now: minutesAfter(30) });

    expect(requests).toHaveLength(1);

    twilioAnswer = { statusCode: 200, body: { status: "active" } };

    await ServerCredentialsCheckService.checkDue({ now: minutesAfter(60) });

    expect(requests).toHaveLength(2);
    expect(statusOf(ServerSendingChannel.SMS)).toMatchObject({
      state: ServerSendingState.Untested,
      credentialsCheckedAt: minutesAfter(60).toISOString(),
    });
    expect(statusOf(ServerSendingChannel.SMS).isCredentialsRefused).toBe(
      undefined,
    );

    await ServerCredentialsCheckService.checkDue({
      now: minutesAfter(60 + 22 * 60),
    });

    expect(requests).toHaveLength(2);

    await ServerCredentialsCheckService.checkDue({
      now: minutesAfter(60 + 23 * 60),
    });

    expect(requests).toHaveLength(3);
  });

  test("saved settings are asked about at the next run", async () => {
    twilioAnswer = { statusCode: 200, body: { status: "active" } };

    await ServerCredentialsCheckService.checkDue({ now: NOW });

    // A save forgets what the channels remembered (forgetChannels).
    storedConfig = { ...TWILIO_SET_UP, twilioAuthToken: "a-new-token-0123" };
    ServerSendingStatus.clearCache();

    await ServerCredentialsCheckService.checkDue({ now: minutesAfter(5) });

    expect(requests).toHaveLength(2);
  });
});

test("a suspended Twilio account is shown as suspended", async () => {
  storedConfig = { ...TWILIO_SET_UP };
  twilioAnswer = {
    statusCode: 200,
    body: { sid: ACCOUNT_SID, status: "suspended" },
  };

  await ServerCredentialsCheckService.checkDue({ now: NOW });

  expect(statusOf(ServerSendingChannel.SMS)).toMatchObject({
    state: ServerSendingState.Failing,
    lastFailure:
      "Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it.",
    isCredentialsRefused: true,
  });
});

test("every channel set up is asked, with a read, and nothing is sent", async () => {
  storedConfig = {
    ...TWILIO_SET_UP,
    ...RESEND_SET_UP,
    ...WHATSAPP_SET_UP,
    ...TELEGRAM_SET_UP,
  };

  (getEmailServerType as Mock<typeof getEmailServerType>).mockResolvedValue(
    EmailServerType.Resend,
  );
  (
    getGlobalEmailProviderServer as Mock<typeof getGlobalEmailProviderServer>
  ).mockResolvedValue({
    transportType: MailTransportType.Resend,
    username: "",
    password: "",
    apiKey: "re_key",
    fromEmail: new Email("alerts@example.com"),
    fromName: "OneUptime",
  } as EmailServer);
  (
    getMetaWhatsAppConfig as Mock<typeof getMetaWhatsAppConfig>
  ).mockResolvedValue({
    accessToken: "EAAG-access-token",
    phoneNumberId: "106540352242922",
    apiVersion: "v23.0",
  });
  (getTelegramConfig as Mock<typeof getTelegramConfig>).mockResolvedValue({
    botToken: BOT_TOKEN,
  });

  const send: SpyInstance<typeof MailService.send> = jest.spyOn(
    MailService,
    "send",
  );
  const getTransporter: SpyInstance<typeof TransporterPool.getTransporter> =
    jest.spyOn(TransporterPool, "getTransporter");

  const run: { checked: Array<string> } =
    await ServerCredentialsCheckService.checkDue({ now: NOW });

  expect(run.checked).toEqual(["Twilio", "Email", "WhatsApp", "Telegram"]);
  expect(
    requests.map((request: CaughtRequest) => {
      return `${request.method.toUpperCase()} ${request.url}`;
    }),
  ).toEqual([
    `GET https://api.twilio.com/2010-04-01/Accounts/${ACCOUNT_SID}.json`,
    "GET https://api.resend.com/domains",
    "GET https://graph.facebook.com/v23.0/106540352242922?fields=id",
    `GET https://api.telegram.org/bot${BOT_TOKEN}/getMe`,
  ]);

  for (const request of requests) {
    expect(request.body).toBeUndefined();
  }

  expect(Twilio).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
  expect(getTransporter).not.toHaveBeenCalled();

  // Taken everywhere: when each was checked, and nothing counted as sent.
  for (const channel of [
    ServerSendingChannel.Email,
    ServerSendingChannel.SMS,
    ServerSendingChannel.Call,
  ]) {
    expect(statusOf(channel)).toMatchObject({
      state: ServerSendingState.Untested,
      hasWorked: false,
      credentialsCheckedAt: NOW.toISOString(),
    });
  }

  for (const channel of [
    ServerExtendedSendingChannel.WhatsApp,
    ServerExtendedSendingChannel.Telegram,
  ]) {
    expect(extendedStatusOf(channel)).toMatchObject({
      state: ServerSendingState.Untested,
      hasWorked: false,
      credentialsCheckedAt: NOW.toISOString(),
      isCredentialsRefused: false,
    });
  }
});

test("SMS and calls through the server's own gateway: no Twilio account to ask about", async () => {
  storedConfig = {
    ...TWILIO_SET_UP,
    callAndSmsProvider: "Gateway",
    callAndSmsGatewayUrl: "https://gateway.internal.example.com/oneuptime",
    callAndSmsGatewaySecret: "6".repeat(64),
  };

  const run: { checked: Array<string> } =
    await ServerCredentialsCheckService.checkDue({ now: NOW });

  expect(run.checked).toEqual([]);
  expect(requests).toEqual([]);
});

test("nothing set up: nothing asked", async () => {
  storedConfig = {};

  expect(
    (await ServerCredentialsCheckService.checkDue({ now: NOW })).checked,
  ).toEqual([]);
  expect(requests).toEqual([]);
  expect(writeServerSendingHealth).not.toHaveBeenCalled();
});

test("settings a send would refuse to read: the check could not ask, and says why", async () => {
  storedConfig = { ...TELEGRAM_SET_UP };

  (getTelegramConfig as Mock<typeof getTelegramConfig>).mockRejectedValue(
    new BadDataException("Global Config not found"),
  );

  await ServerCredentialsCheckService.checkDue({ now: NOW });

  expect(requests).toEqual([]);
  expect(extendedStatusOf(ServerExtendedSendingChannel.Telegram)).toMatchObject(
    {
      state: ServerSendingState.Untested,
      credentialsCheckedAt: NOW.toISOString(),
      credentialsUnchecked: "Global Config not found",
    },
  );
});
