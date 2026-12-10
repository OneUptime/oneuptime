import { mockRouter } from "Common/Tests/Server/API/Helpers";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import TelegramVerificationToken from "Common/Server/Utils/TelegramVerificationToken";
import Response from "Common/Server/Utils/Response";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
    },
    EXTERNAL_FAULT: { fault: "external" },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: { isAuthorizedServiceMiddleware: jest.fn() },
  };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      updateOneById: jest.fn(),
      getTelegramWebhookSecretToken: jest.fn(),
    },
  };
});

jest.mock("Common/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: jest.fn(),
    },
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const URLClass: typeof import("Common/Types/API/URL").default = (
    jest.requireActual("Common/Types/API/URL") as {
      default: typeof import("Common/Types/API/URL").default;
    }
  ).default;

  return {
    ...actual,
    AppApiClientUrl: URLClass.fromString("https://status.example.com/api"),
  };
});

jest.mock("../../FeatureSet/Notification/Config", () => {
  return {
    __esModule: true,
    TelegramTextDefaultCostInCents: 0,
    getTelegramConfig: jest.fn(),
  };
});

import "../../FeatureSet/Notification/API/Telegram";
import { getTelegramConfig } from "../../FeatureSet/Notification/Config";
import TelegramService, {
  validateTelegramWebhookUrl,
} from "../../FeatureSet/Notification/Services/TelegramService";

const VALID_BOT_TOKEN: string =
  "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321";
const VALID_SECRET: string = "oneuptime_telegram_secret_0123456789ABCDEF";

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<unknown>;

const REGISTERED_POST_CALLS: Array<Array<unknown>> = (
  mockRouter.post as unknown as jest.Mock
).mock.calls.slice();

function getPostRoute(routePath: string): {
  middlewares: Array<unknown>;
  handler: RouteHandler;
} {
  const match: Array<unknown> | undefined = REGISTERED_POST_CALLS.find(
    (call: Array<unknown>): boolean => {
      return call[0] === routePath;
    },
  );

  if (!match) {
    throw new Error(`POST route ${routePath} was not registered.`);
  }

  return {
    middlewares: match.slice(1, -1),
    handler: match[match.length - 1] as RouteHandler,
  };
}

function createReq(body: JSONObject = {}): ExpressRequest {
  return {
    body,
    headers: {},
  } as unknown as ExpressRequest;
}

function createRes(): ExpressResponse {
  return {
    sendStatus: jest.fn(),
  } as unknown as ExpressResponse;
}

const globalConfigService: jest.Mocked<typeof GlobalConfigService> =
  jest.mocked(GlobalConfigService);

const apiMock: jest.Mocked<typeof API> = jest.mocked(API);
const responseMock: { sendJsonObjectResponse: jest.Mock } =
  Response as unknown as {
    sendJsonObjectResponse: jest.Mock;
  };
const getTelegramConfigMock: jest.MockedFunction<typeof getTelegramConfig> =
  jest.mocked(getTelegramConfig);

// The global config row, holding the Telegram settings given.
function globalConfigWith(settings: {
  telegramBotToken?: string;
  telegramPollForUpdates?: boolean;
  telegramWebhookSecretToken?: string;
}): GlobalConfig {
  return Object.assign(new GlobalConfig(), settings);
}

describe("Telegram setup endpoints & Bot API helpers", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getTelegramConfigMock.mockResolvedValue({
      botToken: VALID_BOT_TOKEN,
      botUsername: "OneUptimeAlertsBot",
    });
  });

  test("all four setup endpoints require master-admin authorization", () => {
    for (const routePath of [
      "/connect",
      "/verify-bot",
      "/register-webhook",
      "/webhook-info",
    ]) {
      const { middlewares } = getPostRoute(routePath);
      expect(middlewares).toContain(
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      );
    }
  });

  describe("TelegramVerificationToken.mintWebhookSecret", () => {
    test("mints a strong, unique webhook secret", () => {
      const first: string = TelegramVerificationToken.mintWebhookSecret();
      const second: string = TelegramVerificationToken.mintWebhookSecret();

      expect(TelegramVerificationToken.isWebhookSecretStrong(first)).toBe(true);
      expect(TelegramVerificationToken.isWebhookSecretStrong(second)).toBe(
        true,
      );
      expect(first).not.toBe(second);
    });
  });

  describe("validateTelegramWebhookUrl", () => {
    test("accepts valid HTTPS webhook URLs", () => {
      expect(
        validateTelegramWebhookUrl(
          "https://status.example.com/api/notification/telegram/webhook",
        ),
      ).toBe("https://status.example.com/api/notification/telegram/webhook");
    });

    test("rejects plain HTTP URLs with guidance toward polling", () => {
      expect(() => {
        validateTelegramWebhookUrl(
          "http://localhost/api/notification/telegram/webhook",
        );
      }).toThrow(/HTTPS/);
    });

    test("rejects URLs containing embedded credentials", () => {
      expect(() => {
        validateTelegramWebhookUrl(
          "https://user:pass@status.example.com/api/notification/telegram/webhook",
        );
      }).toThrow(/credentials/i);
    });
  });

  describe("TelegramService.verifyBotToken", () => {
    test("rejects curl commands and malformed tokens before calling Telegram", async () => {
      await expect(
        TelegramService.verifyBotToken(
          'curl -X POST "https://api.telegram.org/bot123/setWebhook"',
        ),
      ).rejects.toThrow(BadDataException);
      expect(apiMock.post).not.toHaveBeenCalled();
    });

    test("calls getMe and returns bot identity", async () => {
      apiMock.post.mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          {
            ok: true,
            result: {
              id: 8012345678,
              is_bot: true,
              first_name: "OneUptime Alerts",
              username: "OneUptimeAlertsBot",
            },
          },
          {},
        ),
      );

      const identity: {
        id: number;
        username: string;
        firstName: string;
      } = await TelegramService.verifyBotToken(VALID_BOT_TOKEN);

      expect(identity).toEqual({
        id: 8012345678,
        username: "OneUptimeAlertsBot",
        firstName: "OneUptime Alerts",
      });
      expect(apiMock.post).toHaveBeenCalledTimes(1);
      const callArg: { url: { toString(): string } } = apiMock.post.mock
        .calls[0]![0] as {
        url: { toString(): string };
      };
      expect(callArg.url.toString()).toBe(
        `https://api.telegram.org/bot${VALID_BOT_TOKEN}/getMe`,
      );
    });

    test("redacts the bot token when Telegram returns an error containing it", async () => {
      apiMock.post.mockResolvedValue(
        new HTTPErrorResponse(
          500,
          {
            description: `Failure with token ${VALID_BOT_TOKEN}`,
          },
          {},
        ),
      );

      await expect(
        TelegramService.verifyBotToken(VALID_BOT_TOKEN),
      ).rejects.toThrow(/\[REDACTED\]/);
    });
  });

  describe("POST /connect", () => {
    test("verifies token via getMe, saves token + auto-detected username, enables polling for new setups, and removes any old webhook", async () => {
      apiMock.post
        .mockResolvedValueOnce(
          new HTTPResponse<JSONObject>(
            200,
            {
              ok: true,
              result: {
                id: 8012345678,
                first_name: "OneUptime Bot",
                username: "OneUptimeAlertsBot",
              },
            },
            {},
          ),
        )
        .mockResolvedValueOnce(
          new HTTPResponse<JSONObject>(200, { ok: true, result: true }, {}),
        );

      globalConfigService.findOneBy.mockResolvedValue(globalConfigWith({}));
      globalConfigService.updateOneById.mockResolvedValue(1);

      const { handler } = getPostRoute("/connect");
      const req: ExpressRequest = createReq({ botToken: VALID_BOT_TOKEN });
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(globalConfigService.updateOneById).toHaveBeenCalledWith({
        id: ObjectID.getZeroObjectID(),
        data: {
          telegramBotToken: VALID_BOT_TOKEN,
          telegramBotUsername: "OneUptimeAlertsBot",
          telegramPollForUpdates: true,
        },
        props: {
          isRoot: true,
        },
      });
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          botUsername: "OneUptimeAlertsBot",
          botFirstName: "OneUptime Bot",
          pollForUpdates: true,
        },
      );
      // Second call is deleteWebhook to make polling work immediately.
      const secondCall: { url: { toString(): string } } = apiMock.post.mock
        .calls[1]![0] as {
        url: { toString(): string };
      };
      expect(secondCall.url.toString()).toContain("/deleteWebhook");
    });

    test("preserves existing webhook mode when rotating token on an already-configured webhook installation", async () => {
      apiMock.post.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            ok: true,
            result: {
              id: 8012345678,
              first_name: "OneUptime Bot",
              username: "OneUptimeAlertsBot",
            },
          },
          {},
        ),
      );

      globalConfigService.findOneBy.mockResolvedValue(
        globalConfigWith({
          telegramBotToken: VALID_BOT_TOKEN,
          telegramPollForUpdates: false,
          telegramWebhookSecretToken: VALID_SECRET,
        }),
      );
      globalConfigService.updateOneById.mockResolvedValue(1);

      const { handler } = getPostRoute("/connect");
      const req: ExpressRequest = createReq({ botToken: VALID_BOT_TOKEN });
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(globalConfigService.updateOneById).toHaveBeenCalledWith(
        expect.objectContaining({
          data: expect.objectContaining({
            telegramPollForUpdates: false,
          }),
        }),
      );
      // Should NOT delete the webhook when keeping webhook mode.
      expect(apiMock.post).toHaveBeenCalledTimes(1);
    });
  });

  describe("POST /register-webhook", () => {
    test("mints a strong secret, saves it before setWebhook, registers with Telegram, and never returns the secret", async () => {
      globalConfigService.findOneBy.mockResolvedValue(
        globalConfigWith({
          telegramBotToken: VALID_BOT_TOKEN,
          telegramPollForUpdates: true,
          telegramWebhookSecretToken: "",
        }),
      );
      globalConfigService.updateOneById.mockResolvedValue(1);
      apiMock.post.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(200, { ok: true, result: true }, {}),
      );

      const { handler } = getPostRoute("/register-webhook");
      const req: ExpressRequest = createReq({});
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(globalConfigService.updateOneById).toHaveBeenCalledTimes(1);
      const savedData: {
        telegramWebhookSecretToken: string;
        telegramPollForUpdates: boolean;
      } = (
        globalConfigService.updateOneById.mock.calls[0]![0] as {
          data: {
            telegramWebhookSecretToken: string;
            telegramPollForUpdates: boolean;
          };
        }
      ).data;
      expect(savedData.telegramPollForUpdates).toBe(false);
      expect(
        TelegramVerificationToken.isWebhookSecretStrong(
          savedData.telegramWebhookSecretToken,
        ),
      ).toBe(true);

      const setWebhookCall: { url: { toString(): string }; data: JSONObject } =
        apiMock.post.mock.calls[0]![0] as {
          url: { toString(): string };
          data: JSONObject;
        };
      expect(setWebhookCall.url.toString()).toBe(
        `https://api.telegram.org/bot${VALID_BOT_TOKEN}/setWebhook`,
      );
      expect(setWebhookCall.data).toEqual({
        url: "https://status.example.com/api/notification/telegram/webhook",
        secret_token: savedData.telegramWebhookSecretToken,
        allowed_updates: ["message"],
      });

      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          webhookUrl:
            "https://status.example.com/api/notification/telegram/webhook",
          registered: true,
        },
      );
    });

    test("rolls back settings when Telegram rejects setWebhook", async () => {
      globalConfigService.findOneBy.mockResolvedValue(
        globalConfigWith({
          telegramBotToken: VALID_BOT_TOKEN,
          telegramPollForUpdates: true,
          telegramWebhookSecretToken: "",
        }),
      );
      globalConfigService.updateOneById.mockResolvedValue(1);
      apiMock.post.mockResolvedValueOnce(
        new HTTPErrorResponse(
          400,
          { description: "Bad Request: failed to resolve host" },
          {},
        ),
      );

      const { handler } = getPostRoute("/register-webhook");
      const req: ExpressRequest = createReq({});
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      // Second updateOneById restores polling=true and empty secret.
      expect(globalConfigService.updateOneById).toHaveBeenCalledTimes(2);
      expect(globalConfigService.updateOneById).toHaveBeenLastCalledWith({
        id: ObjectID.getZeroObjectID(),
        data: {
          telegramWebhookSecretToken: "",
          telegramPollForUpdates: true,
        },
        props: {
          isRoot: true,
        },
      });
    });

    test("refuses when no bot token is configured", async () => {
      globalConfigService.findOneBy.mockResolvedValue(globalConfigWith({}));

      const { handler } = getPostRoute("/register-webhook");
      const req: ExpressRequest = createReq({});
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(apiMock.post).not.toHaveBeenCalled();
    });
  });

  describe("POST /webhook-info", () => {
    test("returns safe non-secret webhook status from Telegram", async () => {
      apiMock.post.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            ok: true,
            result: {
              url: "https://status.example.com/api/notification/telegram/webhook",
              has_custom_certificate: false,
              pending_update_count: 2,
              last_error_date: 1730000000,
              last_error_message: `Error contacting webhook with ${VALID_BOT_TOKEN}`,
            },
          },
          {},
        ),
      );

      const { handler } = getPostRoute("/webhook-info");
      const req: ExpressRequest = createReq({});
      const res: ExpressResponse = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          url: "https://status.example.com/api/notification/telegram/webhook",
          hasCustomCertificate: false,
          pendingUpdateCount: 2,
          lastErrorDate: 1730000000,
          lastErrorMessage: "Error contacting webhook with [REDACTED]",
        },
      );
    });
  });
});
