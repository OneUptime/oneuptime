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
 * THE SLACK AND MICROSOFT TEAMS APPS THE SERVER RUNS WITH, AS IT WRITES
 * THEM DOWN (#12944).
 *
 * WorkspaceAppHealthStatus writes how the apps fare on the one settings
 * row, from what the code that uses them tells (recordOutcome) and from the
 * server's own check of its Teams app (checkMicrosoftTeamsApp). The row is
 * stood in for here: findOneById answers what was written, and every write
 * is caught. The settings are the test's to set, and so are the Slack
 * workspaces projects are connected to (#13058).
 */

const mockRow: { slack: unknown; teams: unknown } = {
  slack: null,
  teams: null,
};
const findOneById: Mock = jest.fn();
const updateColumnsByIdWithoutHooks: Mock = jest.fn();
const findConnections: Mock = jest.fn();

const mockSettings: Record<string, string | null> = {};

jest.mock("../../../../Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: (...args: Array<unknown>): unknown => {
        return findOneById(...args);
      },
      updateColumnsByIdWithoutHooks: (...args: Array<unknown>): unknown => {
        return updateColumnsByIdWithoutHooks(...args);
      },
    },
  };
});

jest.mock(
  "../../../../Server/Services/WorkspaceProjectAuthTokenService",
  () => {
    return {
      __esModule: true,
      default: {
        findBy: (...args: Array<unknown>): unknown => {
          return findConnections(...args);
        },
      },
    };
  },
);

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual, __esModule: true };

  for (const name of [
    "SlackAppClientId",
    "SlackAppClientSecret",
    "SlackAppSigningSecret",
    "MicrosoftTeamsAppClientId",
    "MicrosoftTeamsAppClientSecret",
    "MicrosoftTeamsAppTenantId",
    "MicrosoftTeamsCloudSetting",
  ]) {
    Object.defineProperty(mocked, name, {
      enumerable: true,
      get: (): string | null => {
        return mockSettings[name] ?? null;
      },
    });
  }

  return mocked;
});

import WorkspaceAppHealthStatus from "../../../../Server/Utils/Workspace/WorkspaceAppHealthStatus";
import WorkspaceAppOutcomes, {
  WorkspaceAppOutcome,
} from "../../../../Server/Utils/Workspace/WorkspaceAppOutcomes";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsSignInOutcome,
  WorkspaceApp,
  WorkspaceAppProblem,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../../../../Types/Workspace/WorkspaceAppHealth";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import logger from "../../../../Server/Utils/Logger";

const T0: number = new Date("2026-12-04T08:00:00.000Z").getTime();
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

function at(offset: number): Date {
  return new Date(T0 + offset);
}

/*
 * The Slack workspace one project here is connected to, and the Enterprise
 * organization another is connected to as a whole (#13058).
 */
const CONNECTED_WORKSPACE: string = "T0CONNECTED";
const CONNECTED_ORGANIZATION: string = "E0CONNECTED";

// The Microsoft Teams tenant a project here is connected to (#13057).
const CONNECTED_TENANT: string = "5e6f7a80-3f1a-4c52-9d61-2c4b7d0e4b9a";

// A request Slack sent from the connected workspace, refused for its signature.
const REFUSED_FROM_CONNECTED: WorkspaceAppOutcome = {
  kind: "slack-request",
  isAccepted: false,
  workspaceIds: [CONNECTED_WORKSPACE],
};

function setAll(): void {
  Object.assign(mockSettings, {
    SlackAppClientId: "1234.5678",
    SlackAppClientSecret: "slack-client-secret",
    SlackAppSigningSecret: "slack-signing-secret",
    MicrosoftTeamsAppClientId: "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80",
    MicrosoftTeamsAppClientSecret: "teams-client-secret",
    MicrosoftTeamsAppTenantId: "0d3b1c0e-58f1-4bd1-8bb0-2b0f6f3f6c11",
  });
}

// What MSAL throws when Entra refuses an expired client secret.
function expiredSecretError(): Error {
  return Object.assign(
    new Error(
      "invalid_client: Error(s): 7000222 - Timestamp: 2026-12-04 08:12:00Z - Description: AADSTS7000222: The provided client secret keys for app '3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80' are expired. Visit the Azure portal to create new keys for your app. Trace ID: 0c7f5c0e Correlation ID: 5d2c8b1a",
    ),
    {
      errorCode: "invalid_client",
      errorMessage:
        "Error(s): 7000222 - Timestamp: 2026-12-04 08:12:00Z - Description: AADSTS7000222: The provided client secret keys for app '3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80' are expired. Visit the Azure portal to create new keys for your app. Trace ID: 0c7f5c0e Correlation ID: 5d2c8b1a",
      errorNo: "7000222",
      status: 401,
    },
  );
}

function statusOf(
  statuses: Array<WorkspaceAppStatus>,
  app: WorkspaceApp,
): WorkspaceAppStatus {
  return statuses.find((status: WorkspaceAppStatus): boolean => {
    return status.app === app;
  })!;
}

beforeEach(() => {
  mockRow.slack = null;
  mockRow.teams = null;

  for (const name of Object.keys(mockSettings)) {
    delete mockSettings[name];
  }

  setAll();
  WorkspaceAppHealthStatus.clearCache();

  findConnections.mockImplementation(
    async (input: unknown): Promise<Array<{ workspaceProjectId: string }>> => {
      if (
        (input as { query?: { workspaceType?: unknown } }).query
          ?.workspaceType === WorkspaceType.MicrosoftTeams
      ) {
        return [{ workspaceProjectId: CONNECTED_TENANT }];
      }

      return [
        { workspaceProjectId: CONNECTED_WORKSPACE },
        { workspaceProjectId: CONNECTED_ORGANIZATION },
      ];
    },
  );

  findOneById.mockImplementation(async (): Promise<GlobalConfig> => {
    const config: GlobalConfig = new GlobalConfig();

    config.slackAppHealth = mockRow.slack as JSONObject;
    config.microsoftTeamsAppHealth = mockRow.teams as JSONObject;

    return config;
  });

  updateColumnsByIdWithoutHooks.mockImplementation(
    async (input: unknown): Promise<void> => {
      const data: Record<string, unknown> = (
        input as { data: Record<string, unknown> }
      ).data;

      if ("slackAppHealth" in data) {
        mockRow.slack = data["slackAppHealth"];
      }

      if ("microsoftTeamsAppHealth" in data) {
        mockRow.teams = data["microsoftTeamsAppHealth"];
      }
    },
  );
});

afterEach(() => {
  findOneById.mockReset();
  updateColumnsByIdWithoutHooks.mockReset();
  findConnections.mockReset();
  WorkspaceAppOutcomes.register(null);
  jest.restoreAllMocks();
});

describe("a wrong Slack signing secret", () => {
  test("Slack's requests refused for 10 minutes: Slack fails, since the first; one accepted clears it", async () => {
    for (let minute: number = 0; minute <= 9; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        REFUSED_FROM_CONNECTED,
        at(minute * MINUTE),
      );
    }

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Untested);

    await WorkspaceAppHealthStatus.recordOutcome(
      REFUSED_FROM_CONNECTED,
      at(10 * MINUTE),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SigningSecretRefused,
          since: at(0).toISOString(),
        },
      ],
    });

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: true },
      at(11 * MINUTE),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
      lastWorkedAt: at(11 * MINUTE).toISOString(),
    });
  });

  test("only news is written, one column at a time, with no hooks and updatedAt left alone", async () => {
    for (let minute: number = 0; minute <= 4; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        REFUSED_FROM_CONNECTED,
        at(minute * MINUTE),
      );
    }

    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(1);

    const input: {
      id: ObjectID;
      data: Record<string, unknown>;
      skipUpdateDateColumn: boolean;
    } = updateColumnsByIdWithoutHooks.mock.calls[0]![0] as {
      id: ObjectID;
      data: Record<string, unknown>;
      skipUpdateDateColumn: boolean;
    };

    expect(input.id.toString()).toBe(ObjectID.getZeroObjectID().toString());
    expect(Object.keys(input.data)).toEqual(["slackAppHealth"]);
    expect(input.skipUpdateDateColumn).toBe(true);

    // No secret is kept, only keyed hashes of the settings.
    expect(JSON.stringify(mockRow.slack)).not.toContain("slack-signing-secret");
  });

  test("a new signing secret starts the check again", async () => {
    for (let minute: number = 0; minute <= 10; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        REFUSED_FROM_CONNECTED,
        at(minute * MINUTE),
      );
    }

    mockSettings["SlackAppSigningSecret"] = "the-right-signing-secret";

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Untested);
  });
});

describe("a forged Slack request (#13058)", () => {
  /*
   * Slack's routes are public, and a request's timestamp and signature are
   * headers anyone writes: a refusal says something of the signing secret
   * only when the request names a Slack workspace or Enterprise
   * organization a project here is connected to.
   */
  test.each([
    ["a workspace no project here is connected to", ["T0STRANGER"]],
    ["no workspace at all", []],
    ["nothing a Slack id looks like", ["t0connected", "<T0CONNECTED>", 42]],
    ["nothing", undefined],
  ])(
    "refusals of requests naming %s never say the signing secret is wrong, and nothing is written",
    async (_label: string, workspaceIds: unknown) => {
      for (let minute: number = 0; minute <= 30; minute++) {
        await WorkspaceAppHealthStatus.recordOutcome(
          {
            kind: "slack-request",
            isAccepted: false,
            workspaceIds: workspaceIds as Array<string> | undefined,
          },
          at(minute * MINUTE),
        );
      }

      expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
      expect(
        statusOf(
          await WorkspaceAppHealthStatus.readStatuses(),
          WorkspaceApp.Slack,
        ).state,
      ).toBe(WorkspaceAppState.Untested);
    },
  );

  test("forged refusals in between leave a working Slack app working, and Slack's own still count", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: true },
      at(0),
    );

    for (let minute: number = 1; minute <= 20; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        {
          kind: "slack-request",
          isAccepted: false,
          workspaceIds: ["T0STRANGER"],
        },
        at(minute * MINUTE),
      );
    }

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Working);

    // A request from a workspace of the connected organization does count.
    for (let minute: number = 21; minute <= 31; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        {
          kind: "slack-request",
          isAccepted: false,
          workspaceIds: ["T0MEMBER", CONNECTED_ORGANIZATION],
        },
        at(minute * MINUTE),
      );
    }

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SigningSecretRefused,
          since: at(21 * MINUTE).toISOString(),
        },
      ],
    });
  });

  test("the connected workspaces are read once a minute, however many requests are refused at once", async () => {
    const now: SpyInstance<typeof Date.now> = jest
      .spyOn(Date, "now")
      .mockReturnValue(T0);

    await Promise.all(
      Array.from({ length: 50 }, (): Promise<void> => {
        return WorkspaceAppHealthStatus.recordOutcome(
          {
            kind: "slack-request",
            isAccepted: false,
            workspaceIds: ["T0STRANGER"],
          },
          at(0),
        );
      }),
    );

    expect(findConnections).toHaveBeenCalledTimes(1);
    expect(findConnections.mock.calls[0]![0]).toMatchObject({
      query: { workspaceType: "Slack" },
      select: { workspaceProjectId: true },
      props: { isRoot: true },
    });

    now.mockReturnValue(T0 + 59 * 1000);
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: false, workspaceIds: ["T0OTHER"] },
      at(MINUTE),
    );
    expect(findConnections).toHaveBeenCalledTimes(1);

    // A minute on, a project that connected since is found.
    now.mockReturnValue(T0 + 61 * 1000);
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: false, workspaceIds: ["T0OTHER"] },
      at(MINUTE),
    );
    expect(findConnections).toHaveBeenCalledTimes(2);
  });

  test("accepted requests never read the connected workspaces", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: true },
      at(0),
    );

    expect(findConnections).not.toHaveBeenCalled();
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(1);
  });

  test("connections that cannot be read: the refusal is not counted, and it is logged, never thrown", async () => {
    (logger.warn as unknown as Mock).mockClear();
    findConnections.mockImplementation(async (): Promise<never> => {
      throw new Error("Postgres is away");
    });

    await expect(
      WorkspaceAppHealthStatus.recordOutcome(REFUSED_FROM_CONNECTED, at(0)),
    ).resolves.toBeUndefined();

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      "Could not read the Slack workspaces this server is connected to.",
    );
  });

  test("a run of refusals kept before only connected workspaces counted is not read: forged requests could have made it", async () => {
    for (let minute: number = 0; minute <= 10; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        REFUSED_FROM_CONNECTED,
        at(minute * MINUTE),
      );
    }

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Failing);

    // The same run, as a server before #13058 kept it.
    delete (mockRow.slack as JSONObject)["refusalsOfConnectedWorkspaces"];
    WorkspaceAppHealthStatus.clearCache();

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Untested);
  });
});

describe("a Slack client secret Slack refuses", () => {
  test("a token exchange refused with bad_client_secret fails Slack at once, and one that works clears it", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      {
        kind: "slack-exchange",
        outcome: { isExchanged: false, error: "bad_client_secret" },
      },
      at(0),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.ClientCredentialsRefused,
          code: "bad_client_secret",
        },
      ],
    });

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-exchange", outcome: { isExchanged: true } },
      at(MINUTE),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.Slack,
      ).state,
    ).toBe(WorkspaceAppState.Working);
  });
});

describe("an expired Microsoft Teams client secret", () => {
  test("found at the first post that fails, with Entra's error; a sign-in that works clears it", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      {
        kind: "microsoft-teams-sign-in",
        isSignedIn: false,
        error: expiredSecretError(),
      },
      at(0),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SecretExpired,
          since: at(0).toISOString(),
          code: "AADSTS7000222",
        },
      ],
    });
    expect(JSON.stringify(mockRow.teams)).not.toContain("Trace ID");

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-sign-in", isSignedIn: true },
      at(HOUR),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ).state,
    ).toBe(WorkspaceAppState.Working);
  });

  test("found by the server's own check within a day when nothing is posted; checked hourly while it fails; clears once it works", async () => {
    const requestToken: Mock<() => Promise<MicrosoftTeamsSignInOutcome>> =
      jest.fn(async (): Promise<MicrosoftTeamsSignInOutcome> => {
        return {
          isSignedIn: false,
          error: WorkspaceAppHealthUtil.readEntraError(expiredSecretError()),
        };
      });
    let now: Date = at(0);
    const clock: () => Date = (): Date => {
      return now;
    };

    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: requestToken,
      now: clock,
    });

    expect(requestToken).toHaveBeenCalledTimes(1);
    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [{ problem: WorkspaceAppProblem.SecretExpired }],
      lastCheckedAt: at(0).toISOString(),
    });

    // Within the hour, it is not asked again.
    now = at(30 * MINUTE);
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: requestToken,
      now: clock,
    });
    expect(requestToken).toHaveBeenCalledTimes(1);

    // An hour on, with a new secret that works.
    now = at(HOUR);
    requestToken.mockResolvedValue({ isSignedIn: true });
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: requestToken,
      now: clock,
    });

    expect(requestToken).toHaveBeenCalledTimes(2);
    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
      lastWorkedAt: at(HOUR).toISOString(),
    });

    // Working: the next check is a day on.
    now = at(HOUR + 23 * HOUR);
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: requestToken,
      now: clock,
    });
    expect(requestToken).toHaveBeenCalledTimes(2);
  });

  test("a check that could not ask says so, and never that the app works", async () => {
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: async (): Promise<MicrosoftTeamsSignInOutcome> => {
        return {
          isSignedIn: false,
          error: WorkspaceAppHealthUtil.readEntraError(
            new Error(
              "The outbound proxy did not open a connection to login.microsoftonline.com:443: it answered 403 Forbidden.",
            ),
          ),
        };
      },
      now: (): Date => {
        return at(0);
      },
    });

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Untested,
      failures: [],
      checkProblem:
        "The outbound proxy did not open a connection to login.microsoftonline.com:443: it answered 403 Forbidden.",
    });
  });
});

describe("the Bot Framework refusing the Teams bot (#13054)", () => {
  test("a post refused for the bot itself fails Teams for every project, written once an hour; a post that goes out clears it", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-sign-in", isSignedIn: true },
      at(0),
    );

    for (let minute: number = 1; minute <= 30; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        {
          kind: "microsoft-teams-post",
          outcome: { isPosted: false, refusal: "401 Unauthorized" },
        },
        at(minute * MINUTE),
      );
    }

    // The sign-in, and the first refusal: the rest are no news.
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(2);
    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.BotRefused,
          since: at(MINUTE).toISOString(),
          code: "401 Unauthorized",
        },
      ],
    });

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-post", outcome: { isPosted: true } },
      at(HOUR),
    );

    expect(
      statusOf(
        await WorkspaceAppHealthStatus.readStatuses(),
        WorkspaceApp.MicrosoftTeams,
      ),
    ).toMatchObject({ state: WorkspaceAppState.Working, failures: [] });
  });

  test("posts that go out while nothing is wrong write nothing", async () => {
    for (let minute: number = 0; minute <= 10; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        { kind: "microsoft-teams-post", outcome: { isPosted: true } },
        at(minute * MINUTE),
      );
    }

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
  });
});

describe("the tokens Teams sends the bot (#13057)", () => {
  const OTHER_APP_ID: string = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";

  // A token the Bot Framework signed for another app ID, from a tenant `tenantId` names.
  function refusedFrom(tenantId: string | undefined): WorkspaceAppOutcome {
    return {
      kind: "microsoft-teams-incoming",
      outcome: {
        isAccepted: false,
        problem: WorkspaceAppProblem.BotAppIdMismatch,
        refusal: OTHER_APP_ID,
      },
      tenantId: tenantId,
    };
  }

  async function teams(): Promise<WorkspaceAppStatus> {
    return statusOf(
      await WorkspaceAppHealthStatus.readStatuses(),
      WorkspaceApp.MicrosoftTeams,
    );
  }

  async function failThrice(): Promise<void> {
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-sign-in", isSignedIn: true },
      at(0),
    );

    for (let minute: number = 1; minute <= 3; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        refusedFrom(CONNECTED_TENANT),
        at(minute * MINUTE),
      );
    }
  }

  test("three refused from a connected tenant fail Teams for every project, naming both app IDs; one accepted clears it", async () => {
    await failThrice();

    // The sign-in, and each refusal until they fail.
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(4);
    expect(await teams()).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.BotAppIdMismatch,
          since: at(MINUTE).toISOString(),
          code: OTHER_APP_ID,
          appId: "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80",
        },
      ],
    });

    // More of the same are no news within the hour.
    await WorkspaceAppHealthStatus.recordOutcome(
      refusedFrom(CONNECTED_TENANT),
      at(10 * MINUTE),
    );
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(4);

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-incoming", outcome: { isAccepted: true } },
      at(11 * MINUTE),
    );

    expect(await teams()).toMatchObject({
      state: WorkspaceAppState.Working,
      failures: [],
    });
  });

  test("a refused token from a tenant no project here is connected to, or naming none, counts for nothing; the tenants are read once a minute", async () => {
    for (let second: number = 0; second < 10; second++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        refusedFrom(
          second % 2 === 0 ? "00000000-0000-4000-8000-000000000000" : undefined,
        ),
        at(second * 1000),
      );
    }

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(findConnections).toHaveBeenCalledTimes(1);
    expect(findConnections).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { workspaceType: WorkspaceType.MicrosoftTeams },
      }),
    );
  });

  test("a tenant is matched whatever case its ID is written in", async () => {
    await WorkspaceAppHealthStatus.recordOutcome(
      refusedFrom(CONNECTED_TENANT.toUpperCase()),
      at(MINUTE),
    );

    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(1);
  });

  test("accepted tokens while nothing is refused write nothing, and never read the tenants", async () => {
    for (let minute: number = 0; minute <= 10; minute++) {
      await WorkspaceAppHealthStatus.recordOutcome(
        { kind: "microsoft-teams-incoming", outcome: { isAccepted: true } },
        at(minute * MINUTE),
      );
    }

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(findConnections).not.toHaveBeenCalled();
  });

  test("tenants that cannot be read: the refusal is not counted, and it is logged, never thrown", async () => {
    findConnections.mockImplementation(async (): Promise<never> => {
      throw new Error("Postgres is away");
    });

    await expect(
      WorkspaceAppHealthStatus.recordOutcome(
        refusedFrom(CONNECTED_TENANT),
        at(MINUTE),
      ),
    ).resolves.toBeUndefined();

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      "Could not read the Microsoft Teams tenants this server is connected to.",
    );
  });

  test("a new client secret keeps the refusals; a new MICROSOFT_TEAMS_CLOUD or app ID forgets them", async () => {
    await failThrice();

    mockSettings["MicrosoftTeamsAppClientSecret"] = "a-new-client-secret";
    WorkspaceAppHealthStatus.clearCache();

    expect(
      (await teams()).failures.map(
        (failure: { problem: WorkspaceAppProblem }) => {
          return failure.problem;
        },
      ),
    ).toEqual([WorkspaceAppProblem.BotAppIdMismatch]);

    mockSettings["MicrosoftTeamsCloudSetting"] = "gcc-high";

    expect((await teams()).failures).toEqual([]);

    mockSettings["MicrosoftTeamsCloudSetting"] = null;
    mockSettings["MicrosoftTeamsAppClientId"] = OTHER_APP_ID;

    expect((await teams()).failures).toEqual([]);
  });

  test("an app that is not fully set up learns nothing from Teams' tokens", async () => {
    mockSettings["MicrosoftTeamsAppTenantId"] = null;

    await WorkspaceAppHealthStatus.recordOutcome(
      refusedFrom(CONNECTED_TENANT),
      at(MINUTE),
    );

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(findConnections).not.toHaveBeenCalled();
  });
});

describe("an app that is not fully set up", () => {
  test("learns nothing, and is never checked: its settings say what is wrong", async () => {
    mockSettings["MicrosoftTeamsAppClientSecret"] = null;
    mockSettings["SlackAppSigningSecret"] = "  ";

    const requestToken: Mock<() => Promise<MicrosoftTeamsSignInOutcome>> =
      jest.fn(async (): Promise<MicrosoftTeamsSignInOutcome> => {
        return { isSignedIn: true };
      });

    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "slack-request", isAccepted: true },
      at(0),
    );
    await WorkspaceAppHealthStatus.recordOutcome(
      { kind: "microsoft-teams-sign-in", isSignedIn: true },
      at(0),
    );
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: requestToken,
    });

    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(requestToken).not.toHaveBeenCalled();

    const statuses: Array<WorkspaceAppStatus> =
      await WorkspaceAppHealthStatus.readStatuses();

    expect(statusOf(statuses, WorkspaceApp.Slack)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SettingMissing,
          setting: "SLACK_APP_SIGNING_SECRET",
        },
      ],
    });
    expect(statusOf(statuses, WorkspaceApp.MicrosoftTeams)).toMatchObject({
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SettingMissing,
          setting: "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
        },
      ],
    });
  });

  test("none of an app's settings: not set up", async () => {
    for (const name of Object.keys(mockSettings)) {
      mockSettings[name] = null;
    }

    for (const status of await WorkspaceAppHealthStatus.readStatuses()) {
      expect(status.state).toBe(WorkspaceAppState.NotSetUp);
    }
  });
});

describe("as the process starts", () => {
  test("what the code tells reaches recordOutcome, and a write that fails is logged, never thrown", async () => {
    WorkspaceAppHealthStatus.startRecordingOutcomes();

    updateColumnsByIdWithoutHooks.mockImplementation(
      async (): Promise<void> => {
        throw new Error("Postgres is away");
      },
    );

    await expect(
      WorkspaceAppOutcomes.slackRequest(false, [CONNECTED_WORKSPACE]),
    ).resolves.toBeUndefined();
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledTimes(1);
    expect(logger.warn).toHaveBeenCalled();
  });
});
