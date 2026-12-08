import { mockRouter } from "Common/Tests/Server/API/Helpers";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import Response from "Common/Server/Utils/Response";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import Probe from "Common/Models/DatabaseModels/Probe";
import User from "Common/Models/DatabaseModels/User";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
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
 * POST /probe/status-report/offline: WHO IS EMAILED, AND HOW OFTEN (#12968).
 *
 * At each start, every replica of a probe reports what it could not reach.
 *
 *   - A probe that only cannot ping - no CAP_NET_RAW - checks ping monitors
 *     over TCP port 80, and its ICMP self-check shows on its page and in
 *     OneUptime Health. Nobody is emailed, however often it starts; an
 *     older probe still sends the report.
 *   - A probe that cannot reach the internet is emailed about, with a
 *     subject naming it and what is wrong, once a day: the replicas that
 *     start after the first are not.
 *   - On OneUptime's cloud (BILLING_ENABLED=true) nobody is emailed about a
 *     probe at all: these emails are a self-hosted server's.
 */

/*
 * Which server this is: a self-hosted one, unless a test says OneUptime's
 * cloud. Not whatever config.env says of billing, which CI's test-setup.sh
 * turns on.
 *
 * A getter, as the route reads IsBillingEnabled off the module at each
 * report; defineProperty, as a getter in the spread would be read once
 * (SignupMasterAdminElection.test.ts says why).
 */
let mockBillingEnabled: boolean = false;

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual, __esModule: true };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return mockBillingEnabled;
    },
  });

  return mocked;
});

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
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      updateLastAlive: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

// The queue module pulls in BullMQ at import time; mock it out entirely.
jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addProbeIngestJob: jest.fn(),
        addSnmpTrapIngestJob: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Middleware/TelemetryIngestionDisabled", () => {
  return {
    __esModule: true,
    default: {
      middleware: jest.fn(),
      isDisabled: jest.fn(() => {
        return false;
      }),
    },
  };
});

jest.mock("Common/Server/Services/MailService", () => {
  return {
    __esModule: true,
    default: {
      sendMail: jest.fn(() => {
        return Promise.resolve();
      }),
    },
  };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getOwners: jest.fn(),
      getActiveProjectStatusQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

/*
 * Importing the router module registers its routes on the mocked router so
 * the handler can be invoked directly.
 */
import "../../FeatureSet/Telemetry/API/ProbeIngest/Probe";
import ProbeService from "Common/Server/Services/ProbeService";
import ProjectService from "Common/Server/Services/ProjectService";
import MailService from "Common/Server/Services/MailService";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";

type AnyMock = Mock<(...args: Array<any>) => any>;

const ROUTE: string = "/probe/status-report/offline";

const probeService: { findOneBy: AnyMock } = ProbeService as unknown as {
  findOneBy: AnyMock;
};
const projectService: { getOwners: AnyMock } = ProjectService as unknown as {
  getOwners: AnyMock;
};
const mailService: { sendMail: AnyMock } = MailService as unknown as {
  sendMail: AnyMock;
};
const globalConfigService: { findOneBy: AnyMock } =
  GlobalConfigService as unknown as { findOneBy: AnyMock };
const responseUtil: { sendJsonObjectResponse: AnyMock } =
  Response as unknown as { sendJsonObjectResponse: AnyMock };

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");
const PROJECT_ID: ObjectID = new ObjectID(
  "6f1c2b9a-1111-4111-8111-111111111111",
);

let claimTodaysEmail: SpyInstance<typeof GlobalCache.setStringIfNotExists>;
let claimed: Set<string>;

function customProbe(): Probe {
  const probe: Probe = new Probe();
  probe.id = PROBE_ID;
  probe.projectId = PROJECT_ID;
  probe.name = "Office";
  return probe;
}

function globalProbe(): Probe {
  const probe: Probe = new Probe();
  probe.id = PROBE_ID;
  probe.name = "Frankfurt";
  return probe;
}

function owner(email: string): User {
  const user: User = new User();
  user.id = ObjectID.generate();
  user.email = new Email(email);
  return user;
}

// One replica's report, as the probe that sent it.
async function report(statusReport: JSONObject): Promise<void> {
  const probe: Probe = new Probe();
  probe.id = PROBE_ID;

  await mockRouter.match("post", ROUTE).handlerFunction(
    {
      body: { statusReport: statusReport },
      params: {},
      probe: probe,
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    jest.fn() as unknown as NextFunction,
  );
}

// What each email sent was: who to, and its subject.
function sent(): Array<{ to: string; subject: string; vars: JSONObject }> {
  return mailService.sendMail.mock.calls.map((call: Array<unknown>) => {
    const message: {
      toEmail: Email;
      subject: string;
      templateType: EmailTemplateType;
      vars: JSONObject;
    } = call[0] as {
      toEmail: Email;
      subject: string;
      templateType: EmailTemplateType;
      vars: JSONObject;
    };

    expect(message.templateType).toBe(EmailTemplateType.ProbeOffline);

    return {
      to: message.toEmail.toString(),
      subject: message.subject,
      vars: message.vars,
    };
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  claimed = new Set();
  mockBillingEnabled = false;

  // The day's email of each probe, as Valkey holds it.
  claimTodaysEmail = jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (namespace: string, key: string): Promise<boolean> => {
        const at: string = `${namespace}-${key}`;

        if (claimed.has(at)) {
          return false;
        }

        claimed.add(at);
        return true;
      },
    );

  projectService.getOwners.mockResolvedValue([
    owner("owner-1@example.com"),
    owner("owner-2@example.com"),
  ] as never);

  const globalConfig: GlobalConfig = new GlobalConfig();
  globalConfig.adminNotificationEmail = new Email("admin@example.com");
  globalConfigService.findOneBy.mockResolvedValue(globalConfig as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a probe that only cannot ping", () => {
  test("started 5 times, emails nobody", async () => {
    probeService.findOneBy.mockResolvedValue(customProbe() as never);

    for (let start: number = 0; start < 5; start++) {
      await report({
        isPingCheckOffline: true,
        isWebsiteCheckOffline: false,
        isPortCheckOffline: false,
        hostname: "office-1",
      });
    }

    expect(mailService.sendMail).not.toHaveBeenCalled();
    expect(projectService.getOwners).not.toHaveBeenCalled();
    expect(claimTodaysEmail).not.toHaveBeenCalled();
    // The probe is still told its report was received.
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(5);
  });
});

describe("a probe that cannot reach the internet", () => {
  test("emails its project's owners once a day, naming it and what is wrong, however many replicas start", async () => {
    probeService.findOneBy.mockResolvedValue(customProbe() as never);

    for (let start: number = 0; start < 5; start++) {
      await report({
        isPingCheckOffline: true,
        isWebsiteCheckOffline: true,
        isPortCheckOffline: true,
        hostname: "office-1",
      });
    }

    expect(
      sent().map((email: { to: string; subject: string }) => {
        return [email.to, email.subject];
      }),
    ).toEqual([
      [
        "owner-1@example.com",
        "ACTION REQUIRED: Probe Office cannot reach the internet",
      ],
      [
        "owner-2@example.com",
        "ACTION REQUIRED: Probe Office cannot reach the internet",
      ],
    ]);
    expect(sent()[0]!.vars["problem"]).toBe("cannot reach the internet");
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(5);
  });

  test("a global probe emails the admin notification email, with the reason spelled right", async () => {
    probeService.findOneBy.mockResolvedValue(globalProbe() as never);

    await report({ isWebsiteCheckOffline: true, hostname: "fra-1" });
    await report({ isWebsiteCheckOffline: true, hostname: "fra-2" });

    expect(sent()).toHaveLength(1);
    expect(sent()[0]!.to).toBe("admin@example.com");
    expect(sent()[0]!.subject).toBe(
      "ACTION REQUIRED: Probe Frankfurt cannot reach websites",
    );
    expect(sent()[0]!.vars["emailReason"]).toContain(
      "because you have listed this email as a notification email in the Admin Dashboard.",
    );
    expect(projectService.getOwners).not.toHaveBeenCalled();
  });

  test("when Valkey cannot say whether it was emailed today, it is emailed", async () => {
    probeService.findOneBy.mockResolvedValue(customProbe() as never);
    claimTodaysEmail.mockRejectedValue(new Error("Cache is not connected"));

    await report({ isPortCheckOffline: true });

    expect(sent()).toHaveLength(2);
    expect(sent()[0]!.subject).toBe(
      "ACTION REQUIRED: Probe Office cannot connect on port 80",
    );
  });
});

describe("on OneUptime's cloud", () => {
  test("nobody is emailed about a probe that cannot reach the internet, a project's or a global one", async () => {
    mockBillingEnabled = true;

    probeService.findOneBy.mockResolvedValue(customProbe() as never);
    await report({
      isPingCheckOffline: true,
      isWebsiteCheckOffline: true,
      isPortCheckOffline: true,
      hostname: "office-1",
    });

    probeService.findOneBy.mockResolvedValue(globalProbe() as never);
    await report({ isWebsiteCheckOffline: true, hostname: "fra-1" });

    expect(mailService.sendMail).not.toHaveBeenCalled();
    expect(claimTodaysEmail).not.toHaveBeenCalled();
    // The probe is still told its report was received.
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(2);
  });
});
