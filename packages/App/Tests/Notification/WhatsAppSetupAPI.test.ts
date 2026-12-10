import { mockRouter } from "Common/Tests/Server/API/Helpers";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import Response from "Common/Server/Utils/Response";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { WhatsAppTemplateIds } from "Common/Types/WhatsApp/WhatsAppTemplates";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { getMetaWhatsAppConfig } from "../../FeatureSet/Notification/Config";
import WhatsAppService, {
  WhatsAppPhoneNumberIdentity,
  WhatsAppTemplateApprovalStatus,
  WhatsAppTemplatesStatusResult,
  redactMetaWhatsAppSecrets,
} from "../../FeatureSet/Notification/Services/WhatsAppService";
import "../../FeatureSet/Notification/API/WhatsApp";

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
      info: jest.fn(),
    },
    EXTERNAL_FAULT: { fault: "external" },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

jest.mock("Common/Server/Middleware/MasterAdminAuthorization", () => {
  return {
    __esModule: true,
    default: { isAuthorizedMasterAdminMiddleware: jest.fn() },
  };
});

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: { isAuthorizedServiceMiddleware: jest.fn() },
  };
});

jest.mock("Common/Server/Middleware/WhatsAppAuthorization", () => {
  return {
    __esModule: true,
    default: { isAuthorizedWhatsAppRequest: jest.fn() },
  };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/WhatsAppLogService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
      create: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserOnCallLogTimelineService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      updateOneBy: jest.fn(),
      markNotSent: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      sendEmailToProjectOwners: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NotificationService", () => {
  return {
    __esModule: true,
    default: {
      rechargeIfBalanceIsLow: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Billing/MessagingBalance", () => {
  return {
    __esModule: true,
    default: {
      payForSentMessage: jest.fn(),
      shouldTellOwnersBalanceIsLow: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/ServerSending/ServerSendingOutcomes", () => {
  return {
    __esModule: true,
    default: {
      recordSucceeded: jest.fn(),
      recordFailed: jest.fn(),
    },
  };
});

jest.mock("Common/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      get: jest.fn(),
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
    DEFAULT_META_WHATSAPP_API_VERSION: "v23.0",
    WhatsAppTextDefaultCostInCents: 0,
    getMetaWhatsAppConfig: jest.fn(),
  };
});

const VALID_ACCESS_TOKEN: string =
  "EAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz987654";
const VALID_PHONE_NUMBER_ID: string = "123456789012345";
const VALID_WABA_ID: string = "987654321098765";

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<unknown>;

const REGISTERED_POST_CALLS: Array<Array<unknown>> = (
  mockRouter.post as unknown as jest.Mock
).mock.calls.slice();
const REGISTERED_GET_CALLS: Array<Array<unknown>> = (
  mockRouter.get as unknown as jest.Mock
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

function getGetRoute(routePath: string): RouteHandler {
  const match: Array<unknown> | undefined = REGISTERED_GET_CALLS.find(
    (call: Array<unknown>): boolean => {
      return call[0] === routePath;
    },
  );

  if (!match) {
    throw new Error(`GET route ${routePath} was not registered.`);
  }

  return match[match.length - 1] as RouteHandler;
}

function createReq(
  body: JSONObject = {},
  query: Record<string, string> = {},
): ExpressRequest {
  return {
    body,
    query,
    headers: {},
  } as unknown as ExpressRequest;
}

function createRes(): {
  res: ExpressResponse;
  sendStatus: ReturnType<typeof jest.fn>;
  status: ReturnType<typeof jest.fn>;
  send: ReturnType<typeof jest.fn>;
} {
  const send: ReturnType<typeof jest.fn> = jest.fn();
  const status: ReturnType<typeof jest.fn> = jest.fn().mockReturnValue({
    send,
  });
  const sendStatus: ReturnType<typeof jest.fn> = jest.fn();
  const res: ExpressResponse = {
    sendStatus,
    status,
    send,
  } as unknown as ExpressResponse;
  return { res, sendStatus, status, send };
}

const globalConfigService: jest.Mocked<typeof GlobalConfigService> =
  jest.mocked(GlobalConfigService);

const apiMock: jest.Mocked<typeof API> = jest.mocked(API);

const responseMock: { sendJsonObjectResponse: jest.Mock } =
  Response as unknown as {
    sendJsonObjectResponse: jest.Mock;
  };

const getMetaWhatsAppConfigMock: jest.MockedFunction<
  typeof getMetaWhatsAppConfig
> = jest.mocked(getMetaWhatsAppConfig);

describe("Meta WhatsApp setup endpoints & Graph API helpers", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getMetaWhatsAppConfigMock.mockResolvedValue({
      accessToken: VALID_ACCESS_TOKEN,
      phoneNumberId: VALID_PHONE_NUMBER_ID,
      businessAccountId: VALID_WABA_ID,
    });
  });

  test("all four new setup endpoints require master-admin authorization", () => {
    for (const routePath of [
      "/connect",
      "/verify-connection",
      "/generate-webhook-token",
      "/templates-status",
    ]) {
      const { middlewares } = getPostRoute(routePath);
      expect(middlewares).toContain(
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      );
    }
  });

  describe("webhook verify token minting and constant-time validation", () => {
    test("mintWebhookVerifyToken generates unique URL-safe high-entropy tokens", () => {
      const first: string = WhatsAppService.mintWebhookVerifyToken();
      const second: string = WhatsAppService.mintWebhookVerifyToken();

      const tokenRegex: RegExp = /^[A-Za-z0-9_-]+$/;
      expect(first.length).toBeGreaterThanOrEqual(40);
      expect(tokenRegex.test(first)).toBe(true);
      expect(first).not.toBe(second);
    });

    test("isWebhookVerifyTokenValid accepts matching tokens and rejects empty or mismatched ones", () => {
      expect(
        WhatsAppService.isWebhookVerifyTokenValid({
          configuredToken: "secret_verify_token_123456",
          providedToken: "secret_verify_token_123456",
        }),
      ).toBe(true);
      expect(
        WhatsAppService.isWebhookVerifyTokenValid({
          configuredToken: "secret_verify_token_123456",
          providedToken: "secret_verify_token_123457",
        }),
      ).toBe(false);
      expect(
        WhatsAppService.isWebhookVerifyTokenValid({
          configuredToken: "",
          providedToken: "secret_verify_token_123456",
        }),
      ).toBe(false);
      expect(
        WhatsAppService.isWebhookVerifyTokenValid({
          configuredToken: "secret_verify_token_123456",
          providedToken: undefined,
        }),
      ).toBe(false);
    });

    test("GET /webhook verifies Meta hub.challenge using constant-time token comparison", async () => {
      const handler: RouteHandler = getGetRoute("/webhook");

      const globalConfig: GlobalConfig = new GlobalConfig();
      globalConfig.metaWhatsAppWebhookVerifyToken = "my_verify_token_12345678";
      globalConfigService.findOneBy.mockResolvedValue(globalConfig);

      const okRes: ReturnType<typeof createRes> = createRes();
      await handler(
        createReq(
          {},
          {
            "hub.mode": "subscribe",
            "hub.verify_token": "my_verify_token_12345678",
            "hub.challenge": "987654321",
          },
        ),
        okRes.res,
        jest.fn(),
      );
      expect(okRes.status).toHaveBeenCalledWith(200);
      expect(okRes.send).toHaveBeenCalledWith("987654321");

      const badRes: ReturnType<typeof createRes> = createRes();
      await handler(
        createReq(
          {},
          {
            "hub.mode": "subscribe",
            "hub.verify_token": "wrong_token_12345678",
            "hub.challenge": "987654321",
          },
        ),
        badRes.res,
        jest.fn(),
      );
      expect(badRes.sendStatus).toHaveBeenCalledWith(403);
    });
  });

  describe("redactMetaWhatsAppSecrets", () => {
    test("scrubs access tokens from error messages", () => {
      expect(
        redactMetaWhatsAppSecrets(
          `Request failed using ${VALID_ACCESS_TOKEN} against Meta`,
          [VALID_ACCESS_TOKEN],
        ),
      ).toBe("Request failed using [REDACTED] against Meta");
    });
  });

  describe("WhatsAppService.verifyCredentials", () => {
    test("rejects invalid access token or non-numeric Phone Number ID before calling Meta", async () => {
      await expect(
        WhatsAppService.verifyCredentials({
          accessToken: `Bearer ${VALID_ACCESS_TOKEN}`,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        }),
      ).rejects.toThrow(BadDataException);

      await expect(
        WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: "+14155551234",
        }),
      ).rejects.toThrow(BadDataException);

      expect(apiMock.get).not.toHaveBeenCalled();
    });

    test("queries Meta Graph API and returns verified phone identity", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            id: VALID_PHONE_NUMBER_ID,
            display_phone_number: "+1 415-555-0199",
            verified_name: "Acme Incident Alerts",
            quality_rating: "GREEN",
          },
          {},
        ),
      );

      const identity: WhatsAppPhoneNumberIdentity =
        await WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        });

      expect(identity).toEqual({
        id: VALID_PHONE_NUMBER_ID,
        displayPhoneNumber: "+1 415-555-0199",
        verifiedName: "Acme Incident Alerts",
        qualityRating: "GREEN",
      });

      const callArg: {
        url: { toString(): string };
        params: Record<string, string>;
        headers: Record<string, string>;
      } = apiMock.get.mock.calls[0]![0] as {
        url: { toString(): string };
        params: Record<string, string>;
        headers: Record<string, string>;
      };
      expect(callArg.url.toString()).toBe(
        `https://graph.facebook.com/v23.0/${VALID_PHONE_NUMBER_ID}`,
      );
      expect(callArg.params["fields"]).toBe(
        "id,display_phone_number,verified_name,quality_rating",
      );
      expect(callArg.headers["Authorization"]).toBe(
        `Bearer ${VALID_ACCESS_TOKEN}`,
      );
    });

    test("maps Meta Graph error codes (190, 100/33, 803, 10/200) to actionable messages and redacts token", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPErrorResponse(
          401,
          {
            error: {
              code: 190,
              message: `Invalid OAuth access token ${VALID_ACCESS_TOKEN}`,
            },
          },
          {},
        ),
      );
      await expect(
        WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        }),
      ).rejects.toThrow(/rejected this access token/i);

      apiMock.get.mockResolvedValueOnce(
        new HTTPErrorResponse(
          400,
          {
            error: {
              code: 100,
              error_subcode: 33,
              message: "Unsupported get request.",
            },
          },
          {},
        ),
      );
      await expect(
        WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        }),
      ).rejects.toThrow(/could not find this ID/i);

      apiMock.get.mockResolvedValueOnce(
        new HTTPErrorResponse(
          403,
          {
            error: {
              code: 200,
              message: "Permissions error",
            },
          },
          {},
        ),
      );
      await expect(
        WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        }),
      ).rejects.toThrow(/whatsapp_business_messaging/i);

      apiMock.get.mockRejectedValueOnce(
        new Error(`ECONNREFUSED for token ${VALID_ACCESS_TOKEN}`),
      );
      let caughtMessage: string = "";
      try {
        await WhatsAppService.verifyCredentials({
          accessToken: VALID_ACCESS_TOKEN,
          phoneNumberId: VALID_PHONE_NUMBER_ID,
        });
      } catch (err: unknown) {
        caughtMessage = err instanceof Error ? err.message : String(err);
      }
      expect(caughtMessage).toContain("[REDACTED]");
      expect(caughtMessage).not.toContain(VALID_ACCESS_TOKEN);
    });
  });

  describe("WhatsAppService.getTemplatesStatus", () => {
    test("paginates via after cursor on graph.facebook.com, matches compatible locales, resolves status precedence, and counts all templates", async () => {
      apiMock.get
        .mockResolvedValueOnce(
          new HTTPResponse<JSONObject>(
            200,
            {
              data: [
                {
                  name: WhatsAppTemplateIds.TestNotification,
                  status: "APPROVED",
                  language: "en_US",
                  category: "UTILITY",
                  rejected_reason: "NONE",
                },
                {
                  name: WhatsAppTemplateIds.VerificationCode,
                  status: "PENDING",
                  language: "en",
                  category: "AUTHENTICATION",
                },
                // Duplicate lower-priority status for TestNotification should not overwrite APPROVED
                {
                  name: WhatsAppTemplateIds.TestNotification,
                  status: "REJECTED",
                  language: "en",
                  rejected_reason: "INVALID_FORMAT",
                },
              ],
              paging: {
                cursors: { after: "cursor_page_2" },
                next: "https://evil.example.com/should-never-be-followed",
              },
            },
            {},
          ),
        )
        .mockResolvedValueOnce(
          new HTTPResponse<JSONObject>(
            200,
            {
              data: [
                {
                  name: WhatsAppTemplateIds.AlertCreated,
                  status: "REJECTED",
                  language: "en_GB",
                  category: "UTILITY",
                  rejected_reason: "TAG_CONTENT_MISMATCH",
                },
              ],
              paging: {},
            },
            {},
          ),
        );

      const result: WhatsAppTemplatesStatusResult =
        await WhatsAppService.getTemplatesStatus({
          accessToken: VALID_ACCESS_TOKEN,
          businessAccountId: VALID_WABA_ID,
        });

      const totalTemplates: number = Object.values(WhatsAppTemplateIds).length;
      expect(result.totalRequired).toBe(totalTemplates);
      expect(result.approvedCount).toBe(1);
      expect(result.pendingCount).toBe(1);
      expect(result.rejectedCount).toBe(1);
      expect(result.missingCount).toBe(totalTemplates - 3);

      // Verify pagination stayed pinned to graph.facebook.com and sent after cursor.
      expect(apiMock.get).toHaveBeenCalledTimes(2);
      const secondCall: {
        url: { toString(): string };
        params: Record<string, string>;
      } = apiMock.get.mock.calls[1]![0] as {
        url: { toString(): string };
        params: Record<string, string>;
      };
      expect(secondCall.url.toString()).toBe(
        `https://graph.facebook.com/v23.0/${VALID_WABA_ID}/message_templates`,
      );
      expect(secondCall.params["after"]).toBe("cursor_page_2");

      const testEntry:
        | WhatsAppTemplatesStatusResult["templates"][number]
        | undefined = result.templates.find(
        (item: WhatsAppTemplatesStatusResult["templates"][number]): boolean => {
          return item.templateId === WhatsAppTemplateIds.TestNotification;
        },
      );
      expect(testEntry).toMatchObject({
        status: WhatsAppTemplateApprovalStatus.Approved,
        language: "en_US",
      });
      expect(testEntry?.rejectedReason).toBeUndefined();

      const rejectedEntry:
        | WhatsAppTemplatesStatusResult["templates"][number]
        | undefined = result.templates.find(
        (item: WhatsAppTemplatesStatusResult["templates"][number]): boolean => {
          return item.templateId === WhatsAppTemplateIds.AlertCreated;
        },
      );
      expect(rejectedEntry).toMatchObject({
        status: WhatsAppTemplateApprovalStatus.Rejected,
        rejectedReason: "TAG_CONTENT_MISMATCH",
      });
    });
  });

  describe("POST /connect", () => {
    test("verifies credentials with Meta, persists them to GlobalConfig, and returns verified identity", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            id: VALID_PHONE_NUMBER_ID,
            display_phone_number: "+1 415-555-0199",
            verified_name: "Acme Alerts",
            quality_rating: "GREEN",
          },
          {},
        ),
      );
      globalConfigService.updateOneById.mockResolvedValue(1);

      const { handler } = getPostRoute("/connect");
      const req: ExpressRequest = createReq({
        accessToken: VALID_ACCESS_TOKEN,
        phoneNumberId: VALID_PHONE_NUMBER_ID,
        businessAccountId: VALID_WABA_ID,
      });
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(globalConfigService.updateOneById).toHaveBeenCalledWith({
        id: ObjectID.getZeroObjectID(),
        data: {
          metaWhatsAppAccessToken: VALID_ACCESS_TOKEN,
          metaWhatsAppPhoneNumberId: VALID_PHONE_NUMBER_ID,
          metaWhatsAppBusinessAccountId: VALID_WABA_ID,
        },
        props: {
          isRoot: true,
        },
      });
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          connected: true,
          id: VALID_PHONE_NUMBER_ID,
          displayPhoneNumber: "+1 415-555-0199",
          verifiedName: "Acme Alerts",
          qualityRating: "GREEN",
        },
      );
    });

    test("does not save credentials when Meta verification fails", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPErrorResponse(
          401,
          { error: { code: 190, message: "Expired token" } },
          {},
        ),
      );

      const { handler } = getPostRoute("/connect");
      const req: ExpressRequest = createReq({
        accessToken: VALID_ACCESS_TOKEN,
        phoneNumberId: VALID_PHONE_NUMBER_ID,
      });
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(globalConfigService.updateOneById).not.toHaveBeenCalled();
    });
  });

  describe("POST /verify-connection", () => {
    test("verifies saved GlobalConfig credentials when body is empty", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            id: VALID_PHONE_NUMBER_ID,
            display_phone_number: "+1 415-555-0199",
            verified_name: "Acme Alerts",
          },
          {},
        ),
      );

      const { handler } = getPostRoute("/verify-connection");
      const req: ExpressRequest = createReq({});
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(getMetaWhatsAppConfigMock).toHaveBeenCalledTimes(1);
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          verified: true,
          id: VALID_PHONE_NUMBER_ID,
          displayPhoneNumber: "+1 415-555-0199",
          verifiedName: "Acme Alerts",
        },
      );
    });
  });

  describe("POST /generate-webhook-token", () => {
    test("mints a CSPRNG verify token, saves it to GlobalConfig, and returns the token and webhook URL", async () => {
      globalConfigService.updateOneById.mockResolvedValue(1);

      const { handler } = getPostRoute("/generate-webhook-token");
      const req: ExpressRequest = createReq({});
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(globalConfigService.updateOneById).toHaveBeenCalledTimes(1);
      const savedToken: string = (
        globalConfigService.updateOneById.mock.calls[0]![0] as {
          data: { metaWhatsAppWebhookVerifyToken: string };
        }
      ).data.metaWhatsAppWebhookVerifyToken;
      expect(savedToken.length).toBeGreaterThanOrEqual(40);
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        {
          verifyToken: savedToken,
          webhookUrl:
            "https://status.example.com/api/notification/whatsapp/webhook",
        },
      );
    });
  });

  describe("POST /templates-status", () => {
    test("returns BadDataException when Business Account ID is not configured", async () => {
      getMetaWhatsAppConfigMock.mockResolvedValueOnce({
        accessToken: VALID_ACCESS_TOKEN,
        phoneNumberId: VALID_PHONE_NUMBER_ID,
        businessAccountId: "",
      });

      const { handler } = getPostRoute("/templates-status");
      const req: ExpressRequest = createReq({});
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(apiMock.get).not.toHaveBeenCalled();
    });

    test("checks template approval status using saved config and returns summary", async () => {
      apiMock.get.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            data: [
              {
                name: WhatsAppTemplateIds.TestNotification,
                status: "APPROVED",
                language: "en",
              },
            ],
          },
          {},
        ),
      );

      const { handler } = getPostRoute("/templates-status");
      const req: ExpressRequest = createReq({});
      const { res } = createRes();
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await handler(req, res, next);

      expect(next).not.toHaveBeenCalled();
      expect(responseMock.sendJsonObjectResponse).toHaveBeenCalledWith(
        req,
        res,
        expect.objectContaining({
          approvedCount: 1,
          totalRequired: Object.values(WhatsAppTemplateIds).length,
        }),
      );
    });
  });
});
