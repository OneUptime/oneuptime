import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import Project from "Common/Models/DatabaseModels/Project";
import WhatsAppLog from "Common/Models/DatabaseModels/WhatsAppLog";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import WhatsAppLogService from "Common/Server/Services/WhatsAppLogService";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import {
  ServerExtendedSendingChannel,
  ServerSendingFailureScope,
  ServerSendingState,
} from "Common/Types/ServerSending/ServerSendingStatus";
import API from "Common/Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import WhatsAppService, {
  WHATSAPP_API_TIMEOUT_MS,
} from "../../FeatureSet/Notification/Services/WhatsAppService";

jest.mock("../../FeatureSet/Notification/Config", () => {
  return {
    WhatsAppTextDefaultCostInCents: 1,
    DEFAULT_META_WHATSAPP_API_VERSION: "v23.0",
    getMetaWhatsAppConfig: jest.fn().mockResolvedValue({
      accessToken: "meta-access-token-123",
      phoneNumberId: "1234567890",
      apiVersion: "v23.0",
    } as never),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("Common/Server/Services/NotificationService", () => {
  return {
    __esModule: true,
    default: { rechargeIfBalanceIsLow: jest.fn() },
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

jest.mock("Common/Server/Services/WhatsAppLogService", () => {
  return {
    __esModule: true,
    default: {
      create: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserOnCallLogTimelineService", () => {
  return {
    __esModule: true,
    default: { markNotSent: jest.fn(), findOneById: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "12031000-0000-4000-8000-000000000010",
);

describe("WhatsAppService timeouts and ServerSendingOutcomes (#12031)", () => {
  let outcomes: Array<ServerSendingOutcome>;

  beforeEach(() => {
    jest.clearAllMocks();
    outcomes = [];

    ServerSendingOutcomes.register(
      async (outcome: ServerSendingOutcome): Promise<void> => {
        outcomes.push(outcome);
      },
    );

    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.name = "Acme";
    project.smsOrCallCurrentBalanceInUSDCents = 10_000;

    jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(project as never);
    jest
      .spyOn(NotificationService, "rechargeIfBalanceIsLow")
      .mockResolvedValue(10_000);
    jest.spyOn(WhatsAppLogService, "create").mockImplementation((async (data: {
      data: WhatsAppLog;
    }) => {
      const log: WhatsAppLog = data.data;
      log.id = ObjectID.generate();
      return log;
    }) as never);
    jest
      .spyOn(WhatsAppLogService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    ServerSendingOutcomes.register(null);
    jest.restoreAllMocks();
  });

  test("passes explicit HTTP timeout to Meta Graph API and records succeeded outcome", async () => {
    jest.spyOn(API, "post").mockResolvedValue({
      jsonData: { messages: [{ id: "wamid.123" }] },
    } as never);

    await WhatsAppService.sendWhatsApp(
      {
        to: new Phone("+14155550199"),
        body: "Incident DB Down",
        templateKey: "incident_created" as never,
        templateVariables: { incident_title: "DB Down" },
      },
      { projectId: PROJECT_ID },
    );

    expect(API.post).toHaveBeenCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: WHATSAPP_API_TIMEOUT_MS,
        }),
      }),
    );

    expect(outcomes).toEqual([
      { channel: ServerExtendedSendingChannel.WhatsApp, succeeded: true },
    ]);
  });

  test("records failed outcome when Meta Graph API returns an error (e.g., expired token)", async () => {
    jest.spyOn(API, "post").mockResolvedValue(
      new HTTPErrorResponse(
        401,
        {
          error: {
            message: "Error validating access token: Session has expired",
          },
        },
        {},
      ) as never,
    );

    await expect(
      WhatsAppService.sendWhatsApp(
        {
          to: new Phone("+14155550199"),
          body: "Incident DB Down",
          templateKey: "incident_created" as never,
          templateVariables: { incident_title: "DB Down" },
        },
        { projectId: PROJECT_ID },
      ),
    ).rejects.toThrow(/Session has expired/);

    // Meta named no code: the server's (#12941).
    expect(outcomes).toEqual([
      {
        channel: ServerExtendedSendingChannel.WhatsApp,
        succeeded: false,
        reason: "Error validating access token: Session has expired",
        scope: ServerSendingFailureScope.Server,
      },
    ]);
  });

  test("does not record ServerSendingOutcomes when rejected before calling Meta", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(null as never);
    const postSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(API, "post");

    await WhatsAppService.sendWhatsApp(
      {
        to: new Phone("+14155550199"),
        body: "Incident DB Down",
        templateKey: "incident_created" as never,
      },
      { projectId: PROJECT_ID },
    );

    expect(postSpy).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("ServerSendingStatus exposes WhatsApp and Telegram health for Health Doctor", () => {
    const config: GlobalConfig = Object.assign(new GlobalConfig(), {
      metaWhatsAppAccessToken: "token",
      metaWhatsAppPhoneNumberId: "12345",
      telegramBotToken: "123456:ABCDEF",
      serverSendingHealth: {
        whatsapp: {
          lastSucceededAt: null,
          lastFailedAt: "2026-12-01T10:00:00.000Z",
          failingSince: "2026-12-01T09:00:00.000Z",
          lastFailure: "Session has expired",
        },
        telegram: {
          lastSucceededAt: "2026-12-01T10:00:00.000Z",
          lastFailedAt: null,
          failingSince: null,
          lastFailure: null,
        },
      },
    });

    const statuses: ReturnType<
      typeof ServerSendingStatus.getExtendedChannelStatusesFrom
    > = ServerSendingStatus.getExtendedChannelStatusesFrom(config);

    expect(statuses).toEqual([
      expect.objectContaining({
        channel: ServerExtendedSendingChannel.WhatsApp,
        state: ServerSendingState.Failing,
        lastFailure: "Session has expired",
        setUpProblem: null,
      }),
      expect.objectContaining({
        channel: ServerExtendedSendingChannel.Telegram,
        state: ServerSendingState.Working,
        setUpProblem: null,
      }),
    ]);
  });
});
