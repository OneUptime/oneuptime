import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createServer, Server } from "http";
import type { Mock, MockedFunction, SpyInstance } from "jest-mock";
import { AddressInfo } from "net";

/*
 * POST /api/admin/health/actions/<kind> (#12802): the fixes OneUptime
 * Health runs itself, when a master admin presses them - automatic pruning
 * turned on, a test email, a queue's failed jobs retried, the pending
 * migrations run and, on the Enterprise Edition, a failed ClickHouse
 * mutation killed or a blocking PostgreSQL process ended.
 *
 * Real HTTP through the real AdminHealth router and the real master-admin
 * middleware, with the session, the re-authentication, the databases, the
 * queues and the Instance Logs table stood in for:
 *
 *   - only a master admin's own session reaches it, never the master API
 *     key, and only once that session confirmed it's its person's: a
 *     session that has not runs nothing and records nothing;
 *   - a request that names nothing to act on, a fix this server does not
 *     run, and the Enterprise Edition's fixes elsewhere are refused before
 *     anyone is asked for a password;
 *   - each run answers what it did, and Instance Logs records who ran it;
 *   - ENCRYPTION_SECRET is made the database's key, with what does not
 *     decrypt with it in the answer, and never while a rotation is under
 *     way (#13026);
 *   - which finding offers which fix is read by this server, from what it
 *     reads (withInstallationHealthActions).
 */

const ADMIN_ID: string = "6f1d2c3b-4a59-4e6f-8a7b-9c0d1e2f3a4b";

jest.mock("Common/Server/Infrastructure/QueueFailedJobs", () => {
  return {
    __esModule: true,
    default: { retry: jest.fn(), discard: jest.fn() },
  };
});

// The master admin a session's token names, for the audit.
jest.mock("Common/Server/Middleware/MasterAdminUser", () => {
  const ObjectIDClass: typeof import("Common/Types/ObjectID").default = (
    jest.requireActual("Common/Types/ObjectID") as {
      default: typeof import("Common/Types/ObjectID").default;
    }
  ).default;

  return {
    __esModule: true,
    readMasterAdminUserId: (): unknown => {
      return new ObjectIDClass("6f1d2c3b-4a59-4e6f-8a7b-9c0d1e2f3a4b");
    },
  };
});

jest.mock(
  "../../FeatureSet/Notification/Services/ServerTestSendService",
  () => {
    return {
      __esModule: true,
      default: { sendEmail: jest.fn() },
    };
  },
);

jest.mock("../../FeatureSet/Workers/Utils/DataMigration", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import AdminHealthRouter from "../../API/AdminHealth";
import {
  ADOPTION_REFUSED_UNCONNECTED,
  INSTALLATION_HEALTH_ACTION_READERS,
  InstallationHealthActionReaders,
  isMigrationRunGoing,
  withInstallationHealthActions,
} from "../../API/AdminHealthActions";
import ServerTestSendService from "../../FeatureSet/Notification/Services/ServerTestSendService";
import RunDatabaseMigrations from "../../FeatureSet/Workers/Utils/DataMigration";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import User from "Common/Models/DatabaseModels/User";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueFailedJobs from "Common/Server/Infrastructure/QueueFailedJobs";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import UserService from "Common/Server/Services/UserService";
import EncryptionSecretAdoption, {
  ADOPTION_REFUSED_WHILE_ROTATING,
  AdoptionOutcome,
  AdoptionResult,
  AdoptionSettings,
} from "Common/Server/Utils/EncryptionSecretRotation/EncryptionSecretAdoption";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Email from "Common/Types/Email";
import Exception from "Common/Types/Exception/Exception";
import ReauthenticationRequiredException from "Common/Types/Exception/ReauthenticationRequiredException";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthActionKind } from "Common/Types/InstallationHealth/InstallationHealthActions";
import { JSONObject } from "Common/Types/JSON";
import { ReauthenticationPurpose } from "Common/Types/Accounts/Reauthentication";
import ObjectID from "Common/Types/ObjectID";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import { ServerTestSendResult } from "Common/Types/ServerSetup/ServerTestSend";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

interface HttpResult {
  status: number;
  body: JSONObject;
}

const retry: MockedFunction<typeof QueueFailedJobs.retry> = jest.mocked(
  QueueFailedJobs.retry,
);
const sendEmail: MockedFunction<typeof ServerTestSendService.sendEmail> =
  jest.mocked(ServerTestSendService.sendEmail);
const runMigrations: MockedFunction<typeof RunDatabaseMigrations> = jest.mocked(
  RunDatabaseMigrations,
);

let httpServer: Server;
let baseUrl: string = "";
let rows: Array<InstanceHealthLog>;
let confirm: SpyInstance<
  typeof MasterAdminAuthorization.assertSessionConfirmed
>;

const signInAs: (isMasterAdmin: boolean) => void = (
  isMasterAdmin: boolean,
): void => {
  jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
    kind: "user",
    session: {
      userId: new ObjectID(ADMIN_ID),
      email: "admin@example.com",
      name: "Admin",
      isMasterAdmin,
    },
  } as unknown as RequestSession);
};

// The Enterprise Edition, licensed for OneUptime Health.
const licensed: () => void = (): void => {
  jest.spyOn(EnterpriseEdition, "assertFeatureAvailable").mockResolvedValue();
};

const post: (kind: string, body?: JSONObject) => Promise<HttpResult> = async (
  kind: string,
  body?: JSONObject,
): Promise<HttpResult> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health/actions/${encodeURIComponent(kind)}`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body || {}),
    },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

// A ClickHouse client that answers how many mutations failing match.
const clickhouseWith: (failing: number) => {
  query: Mock<(data: { query: string }) => Promise<unknown>>;
  command: Mock<(data: { query: string }) => Promise<unknown>>;
} = (
  failing: number,
): {
  query: Mock<(data: { query: string }) => Promise<unknown>>;
  command: Mock<(data: { query: string }) => Promise<unknown>>;
} => {
  const client: {
    query: Mock<(data: { query: string }) => Promise<unknown>>;
    command: Mock<(data: { query: string }) => Promise<unknown>>;
  } = {
    query: jest.fn<(data: { query: string }) => Promise<unknown>>(
      async (): Promise<unknown> => {
        return {
          json: async (): Promise<unknown> => {
            return { data: [{ failing: String(failing) }] };
          },
        };
      },
    ),
    command: jest.fn<(data: { query: string }) => Promise<unknown>>(
      async (): Promise<unknown> => {
        return {};
      },
    ),
  };

  jest
    .spyOn(ClickhouseAppInstance, "getDataSource")
    .mockReturnValue(client as never);

  return client;
};

// A PostgreSQL that answers whether the process blocks, and whether it ended.
const postgresWith: (data: { blocking: boolean; ended: boolean }) => {
  query: Mock<(sql: string, values?: Array<unknown>) => Promise<unknown>>;
} = (data: {
  blocking: boolean;
  ended: boolean;
}): {
  query: Mock<(sql: string, values?: Array<unknown>) => Promise<unknown>>;
} => {
  const dataSource: {
    query: Mock<(sql: string, values?: Array<unknown>) => Promise<unknown>>;
  } = {
    query: jest.fn<(sql: string, values?: Array<unknown>) => Promise<unknown>>(
      async (sql: string): Promise<unknown> => {
        if (sql.includes("pg_terminate_backend")) {
          return [{ ended: data.ended }];
        }

        return [{ blocking: data.blocking }];
      },
    ),
  };

  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue(dataSource as never);

  return dataSource;
};

const flush: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
};

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use("/api/admin/health", AdminHealthRouter);
  app.use(
    (
      error: Exception,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      const status: number =
        typeof error.code === "number" && error.code >= 400 && error.code < 600
          ? error.code
          : 500;
      res.status(status).json({ message: error.message });
    },
  );

  httpServer = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    httpServer.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    httpServer.close((): void => {
      resolve();
    });
  });
});

beforeEach(() => {
  rows = [];
  retry.mockReset();
  sendEmail.mockReset();
  runMigrations.mockReset();

  confirm = jest
    .spyOn(MasterAdminAuthorization, "assertSessionConfirmed")
    .mockResolvedValue();
  jest
    .spyOn(InstanceHealthLogService, "create")
    .mockImplementation((async (data: {
      data: InstanceHealthLog;
    }): Promise<InstanceHealthLog> => {
      rows.push(data.data);
      return data.data;
    }) as never);
  jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may run a fix", () => {
  test("the route takes a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/actions/:kind";
    });

    expect(layers).toHaveLength(1);
    expect(layers[0]?.route?.methods).toEqual({ post: true });
    expect(layers[0]?.route?.stack[0]?.handle).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    );
  });

  test("a user who is not a master admin is refused, and nothing runs or is recorded", async () => {
    signInAs(false);
    const update: SpyInstance<typeof GlobalConfigService.updateOneById> =
      jest.spyOn(GlobalConfigService, "updateOneById");

    const result: HttpResult = await post(
      InstallationHealthActionKind.EnableClickhousePruning,
      { triggerPercent: 90, targetPercent: 80 },
    );

    expect(result.status).toBe(422);
    expect(update).not.toHaveBeenCalled();
    expect(confirm).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("a master admin whose session has not confirmed it's them lately is asked to, and nothing runs or is recorded", async () => {
    signInAs(true);
    confirm.mockRejectedValue(
      new ReauthenticationRequiredException(
        ReauthenticationPurpose.AdminChange,
      ),
    );
    const update: SpyInstance<typeof GlobalConfigService.updateOneById> =
      jest.spyOn(GlobalConfigService, "updateOneById");

    for (const [kind, body] of [
      [
        InstallationHealthActionKind.EnableClickhousePruning,
        { triggerPercent: 90, targetPercent: 80 },
      ],
      [InstallationHealthActionKind.SendTestEmail, {}],
      [InstallationHealthActionKind.RetryFailedJobs, { queue: "Worker" }],
      [InstallationHealthActionKind.RerunPendingMigrations, {}],
    ] as Array<[string, JSONObject]>) {
      const result: HttpResult = await post(kind, body);

      expect(result.status).toBe(400);
    }

    expect(confirm).toHaveBeenCalledTimes(4);
    expect(update).not.toHaveBeenCalled();
    expect(sendEmail).not.toHaveBeenCalled();
    expect(retry).not.toHaveBeenCalled();
    expect(runMigrations).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("a fix OneUptime does not run, or a request that names nothing to act on, is refused before anyone is asked for a password", async () => {
    signInAs(true);

    const unknown: HttpResult = await post("drop-database");

    expect(unknown.status).toBe(400);
    expect(String(unknown.body["message"])).toBe(
      "OneUptime Health runs no fix named drop-database. Name one of: enable-clickhouse-pruning, send-test-email, retry-failed-jobs, rerun-pending-migrations, adopt-encryption-secret, kill-clickhouse-mutation, terminate-postgres-backend.",
    );

    for (const [kind, body] of [
      [
        InstallationHealthActionKind.EnableClickhousePruning,
        { triggerPercent: 80, targetPercent: 90 },
      ],
      [
        InstallationHealthActionKind.EnableClickhousePruning,
        { triggerPercent: 101, targetPercent: 80 },
      ],
      [InstallationHealthActionKind.EnableClickhousePruning, {}],
      [InstallationHealthActionKind.RetryFailedJobs, { queue: "NotAQueue" }],
    ] as Array<[string, JSONObject]>) {
      expect((await post(kind, body)).status).toBe(400);
    }

    expect(confirm).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("the Enterprise Edition's kill and end are refused elsewhere with what the edition says, before anything is read", async () => {
    signInAs(true);
    const clickhouse: ReturnType<typeof clickhouseWith> = clickhouseWith(1);
    const postgres: ReturnType<typeof postgresWith> = postgresWith({
      blocking: true,
      ended: true,
    });

    const kill: HttpResult = await post(
      InstallationHealthActionKind.KillClickhouseMutation,
      { database: "oneuptime", table: "Log", mutation: "mutation_7.txt" },
    );
    const end: HttpResult = await post(
      InstallationHealthActionKind.TerminatePostgresBackend,
      { pid: 4242 },
    );

    for (const result of [kill, end]) {
      expect(result.status).toBe(402);
      expect(result.body["message"]).toBe(
        EnterpriseEdition.COMMUNITY_EDITION_MESSAGE,
      );
    }

    expect(confirm).not.toHaveBeenCalled();
    expect(clickhouse.query).not.toHaveBeenCalled();
    expect(clickhouse.command).not.toHaveBeenCalled();
    expect(postgres.query).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });
});

describe("a master admin who confirmed it's them", () => {
  test("turns automatic pruning on at the trigger and target they chose, saved as them, and Instance Logs records it", async () => {
    signInAs(true);
    const update: SpyInstance<typeof GlobalConfigService.updateOneById> = jest
      .spyOn(GlobalConfigService, "updateOneById")
      .mockResolvedValue(undefined as never);
    const config: GlobalConfig = new GlobalConfig();
    config.clickhouseDataPruningEnabled = true;
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue(config as never);

    const result: HttpResult = await post(
      InstallationHealthActionKind.EnableClickhousePruning,
      { triggerPercent: 90, targetPercent: 80 },
    );

    expect(result.status).toBe(200);
    expect(result.body).toEqual({
      kind: "enable-clickhouse-pruning",
      isDone: true,
      words:
        "Automatic pruning is on. Once a ClickHouse disk is {{trigger}}% full, OneUptime deletes its oldest telemetry until it is {{target}}% full.",
      values: { trigger: "90", target: "80" },
    });
    expect(confirm).toHaveBeenCalledTimes(1);

    const saved: { id: ObjectID; data: JSONObject; props: JSONObject } = update
      .mock.calls[0]![0] as {
      id: ObjectID;
      data: JSONObject;
      props: JSONObject;
    };

    expect(saved.id.toString()).toBe(ObjectID.getZeroObjectID().toString());
    expect(saved.data).toEqual({
      clickhouseDataPruningEnabled: true,
      clickhouseDataPruningThresholdPercent: 90,
      clickhouseDataPruningTargetPercent: 80,
    });
    expect(String(saved.props["userId"])).toBe(ADMIN_ID);

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.ClickHousePruningTurnedOn,
    );
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} turned on automatic pruning of ClickHouse from OneUptime Health: it starts once a disk is 90% full, and deletes the oldest telemetry until it is 80% full.`,
    );
  });

  test("is never told pruning is on when the save did not take, and Instance Logs records that it failed", async () => {
    signInAs(true);
    jest
      .spyOn(GlobalConfigService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue(new GlobalConfig() as never);

    const result: HttpResult = await post(
      InstallationHealthActionKind.EnableClickhousePruning,
      { triggerPercent: 90, targetPercent: 80 },
    );

    expect(result.status).toBe(400);
    expect(rows).toHaveLength(1);
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Failed);
    // The fix by its button's name, which Instance Logs words in the reader's language (#12803).
    expect(rows[0]!.message).toMatch(
      new RegExp(
        `^Master admin ${ADMIN_ID} ran Turn On Automatic Pruning from OneUptime Health, and it failed: Automatic pruning could not be turned on`,
      ),
    );
    expect(rows[0]!.metadata).toEqual(
      expect.objectContaining({
        action: InstallationHealthActionKind.EnableClickhousePruning,
        byUserId: ADMIN_ID,
      }),
    );
  });

  test("Instance Logs records why a fix failed in words, the word after a keyword too, with the secret out (#13393)", async () => {
    signInAs(true);
    jest
      .spyOn(GlobalConfigService, "updateOneById")
      .mockRejectedValue(new Error(MESSAGE_WITH_A_SECRET));

    await post(InstallationHealthActionKind.EnableClickhousePruning, {
      triggerPercent: 90,
      targetPercent: 80,
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Failed);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} ran Turn On Automatic Pruning from OneUptime Health, and it failed: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
    );
  });

  test("sends a test email to their own address, never one the request names, and is told how it went", async () => {
    signInAs(true);
    const user: User = new User();
    user.email = new Email("admin@example.com");
    const findUser: SpyInstance<typeof UserService.findOneById> = jest
      .spyOn(UserService, "findOneById")
      .mockResolvedValue(user as never);
    sendEmail.mockResolvedValue({
      channel: ServerSendingChannel.Email,
      result: ServerTestSendResult.Accepted,
      to: "admin@example.com",
      sentThrough: "smtp.example.com",
      message: null,
    });

    const result: HttpResult = await post(
      InstallationHealthActionKind.SendTestEmail,
      { email: "someone-else@example.com" },
    );

    expect(result.status).toBe(200);
    expect(String((findUser.mock.calls[0]![0] as { id: ObjectID }).id)).toBe(
      ADMIN_ID,
    );
    expect(sendEmail).toHaveBeenCalledTimes(1);
    expect(String(sendEmail.mock.calls[0]![0])).toBe("admin@example.com");
    expect(result.body["isDone"]).toBe(true);
    expect((result.body["testSend"] as JSONObject)["result"]).toBe("accepted");

    expect(rows[0]!.eventType).toBe(InstanceHealthLogEventType.TestEmailSent);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} sent a test email to admin@example.com from OneUptime Health, and smtp.example.com took it.`,
    );
  });

  test("is told the test email did not go out when the mail server refused it, and Instance Logs records why", async () => {
    signInAs(true);
    const user: User = new User();
    user.email = new Email("admin@example.com");
    jest.spyOn(UserService, "findOneById").mockResolvedValue(user as never);
    sendEmail.mockResolvedValue({
      channel: ServerSendingChannel.Email,
      result: ServerTestSendResult.Refused,
      to: "admin@example.com",
      sentThrough: "smtp.example.com",
      message: "535 Authentication failed",
    });

    const result: HttpResult = await post(
      InstallationHealthActionKind.SendTestEmail,
    );

    expect(result.status).toBe(200);
    expect(result.body["isDone"]).toBe(false);
    expect(result.body["words"]).toBe("The test email was not sent.");
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Failed);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} sent a test email to admin@example.com from OneUptime Health, and smtp.example.com refused it: 535 Authentication failed`,
    );
  });

  test("retries the failed jobs of the queue the finding names, as Background Queues does, and is told how many", async () => {
    signInAs(true);
    retry.mockResolvedValue(4);

    const result: HttpResult = await post(
      InstallationHealthActionKind.RetryFailedJobs,
      { queue: QueueName.Worker },
    );

    expect(result.status).toBe(200);
    expect(retry).toHaveBeenCalledWith({
      queueName: QueueName.Worker,
      jobName: null,
    });
    expect(result.body["failedJobs"]).toEqual({
      queue: "Worker",
      job: null,
      action: "retry",
      count: 4,
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.FailedJobsRetried,
    );
  });

  test("runs the pending migrations as a start of this server does, once at a time, and is answered at once", async () => {
    signInAs(true);
    let finish: () => void = (): void => {
      return undefined;
    };
    runMigrations.mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        finish = resolve;
      });
    });

    const first: HttpResult = await post(
      InstallationHealthActionKind.RerunPendingMigrations,
    );
    const second: HttpResult = await post(
      InstallationHealthActionKind.RerunPendingMigrations,
    );

    expect(first.status).toBe(200);
    expect(first.body["words"]).toBe(
      "The pending migrations are running. See how they go under Latest migration run on the Migrations page.",
    );
    expect(second.body["words"]).toBe(
      "The pending migrations are already running. See how they go under Latest migration run on the Migrations page.",
    );
    expect(runMigrations).toHaveBeenCalledTimes(1);
    expect(isMigrationRunGoing()).toBe(true);
    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.PendingMigrationsRun,
    );

    finish();
    await flush();

    expect(isMigrationRunGoing()).toBe(false);
  });

  test("is refused the migrations where a migrate Job applies them, before being asked for a password", async () => {
    signInAs(true);
    jest
      .spyOn(INSTALLATION_HEALTH_ACTION_READERS, "appliesMigrations")
      .mockReturnValue(false);

    const result: HttpResult = await post(
      InstallationHealthActionKind.RerunPendingMigrations,
    );

    expect(result.status).toBe(400);
    expect(String(result.body["message"])).toMatch(
      /RUN_DATABASE_MIGRATIONS_ON_BOOT is false, so a migrate Job applies them/,
    );
    expect(confirm).not.toHaveBeenCalled();
    expect(runMigrations).not.toHaveBeenCalled();
  });
});

describe("adopting ENCRYPTION_SECRET, for a master admin who confirmed it's them (#13026)", () => {
  const LISTED: AdoptionResult["undecryptable"] = [
    {
      table: "ProjectSMTPConfig",
      column: "password",
      count: 2,
      rows: [
        { id: "a1", name: "Mail relay", projectId: "p1" },
        { id: "a2", name: "Backup relay", projectId: "p1" },
      ],
    },
    {
      table: "GlobalConfig",
      column: "twilioAuthToken",
      count: 1,
      rows: [{ id: "g1" }],
    },
  ];

  const adoptionAnswering: (
    result: Partial<AdoptionResult>,
  ) => SpyInstance<typeof EncryptionSecretAdoption.runOn> = (
    result: Partial<AdoptionResult>,
  ): SpyInstance<typeof EncryptionSecretAdoption.runOn> => {
    return jest.spyOn(EncryptionSecretAdoption, "runOn").mockResolvedValue({
      outcome: AdoptionOutcome.Done,
      refusal: null,
      wasTheKey: false,
      isWritten: true,
      undecryptable: [],
      isComplete: true,
      ...result,
    });
  };

  const rotating: (isRotating: boolean) => void = (
    isRotating: boolean,
  ): void => {
    jest
      .spyOn(INSTALLATION_HEALTH_ACTION_READERS, "isEncryptionSecretRotating")
      .mockReturnValue(isRotating);
  };

  test("writes the key check with the key this server runs with, answers what still does not decrypt, and Instance Logs records it", async () => {
    signInAs(true);
    rotating(false);
    const dataSource: Record<string, unknown> = { isInitialized: true };
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(dataSource as never);
    const runOn: SpyInstance<typeof EncryptionSecretAdoption.runOn> =
      adoptionAnswering({ undecryptable: LISTED, isComplete: false });

    const result: HttpResult = await post(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(result.status).toBe(200);
    expect(result.body).toEqual({
      kind: "adopt-encryption-secret",
      isDone: true,
      words:
        "ENCRYPTION_SECRET is now the key this database is encrypted with. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out and restart OneUptime: from then on it checks this key at every start.",
      values: { seconds: "20" },
      adoption: {
        isWritten: true,
        isComplete: false,
        undecryptable: LISTED,
      },
    });
    expect(confirm).toHaveBeenCalledTimes(1);

    // The database this server runs on, written to, its reading bounded so the page is answered.
    expect(runOn).toHaveBeenCalledTimes(1);
    expect(runOn.mock.calls[0]![0]).toBe(dataSource);
    expect(runOn.mock.calls[0]![1] as AdoptionSettings).toEqual({
      apply: true,
      readForMs: 20 * 1000,
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.EncryptionSecretAdopted,
    );
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} made the ENCRYPTION_SECRET this server runs with the key the database is encrypted with, from OneUptime Health. Stored values that do not decrypt with it: 3.`,
    );
  });

  test("a key that already is the database's changes nothing, is said so, and is not recorded", async () => {
    signInAs(true);
    rotating(false);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({} as never);
    adoptionAnswering({ wasTheKey: true, isWritten: false });

    const result: HttpResult = await post(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(result.status).toBe(200);
    expect(result.body["isDone"]).toBe(false);
    expect(result.body["words"]).toBe(
      "ENCRYPTION_SECRET already is the key this database is encrypted with: nothing was changed.",
    );
    expect(rows).toEqual([]);
  });

  test("is refused while ENCRYPTION_SECRET_PREVIOUS is set, before anyone is asked for a password, and nothing is read", async () => {
    signInAs(true);
    rotating(true);
    const runOn: SpyInstance<typeof EncryptionSecretAdoption.runOn> =
      adoptionAnswering({});

    const result: HttpResult = await post(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(result.status).toBe(400);
    expect(result.body["message"]).toBe(ADOPTION_REFUSED_WHILE_ROTATING);
    expect(confirm).not.toHaveBeenCalled();
    expect(runOn).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("says why when PostgreSQL is not connected, or the adoption itself refused, and Instance Logs records that it failed, the reason whole", async () => {
    signInAs(true);
    rotating(false);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(null as never);
    const runOn: SpyInstance<typeof EncryptionSecretAdoption.runOn> =
      adoptionAnswering({});

    const unconnected: HttpResult = await post(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(unconnected.status).toBe(400);
    expect(unconnected.body["message"]).toBe(ADOPTION_REFUSED_UNCONNECTED);
    expect(runOn).not.toHaveBeenCalled();

    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({} as never);
    adoptionAnswering({
      outcome: AdoptionOutcome.Refused,
      refusal: ADOPTION_REFUSED_WHILE_ROTATING,
      isWritten: false,
    });

    const refused: HttpResult = await post(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(refused.status).toBe(400);
    expect(refused.body["message"]).toBe(ADOPTION_REFUSED_WHILE_ROTATING);

    // Scrubbed of secrets as every failure is, and still read as written.
    expect(
      rows.map((row: InstanceHealthLog): Array<unknown> => {
        return [
          row.eventType,
          row.status,
          (row.messageValues as JSONObject)["reason"],
        ];
      }),
    ).toEqual([
      [
        InstanceHealthLogEventType.EncryptionSecretAdopted,
        InstanceHealthLogStatus.Failed,
        ADOPTION_REFUSED_UNCONNECTED,
      ],
      [
        InstanceHealthLogEventType.EncryptionSecretAdopted,
        InstanceHealthLogStatus.Failed,
        ADOPTION_REFUSED_WHILE_ROTATING,
      ],
    ]);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} ran Adopt ENCRYPTION_SECRET from OneUptime Health, and it failed: ${ADOPTION_REFUSED_UNCONNECTED}`,
    );
  });
});

describe("on the Enterprise Edition, a master admin who confirmed it's them", () => {
  test("kills the failed mutation they name, and only that one", async () => {
    signInAs(true);
    licensed();
    const clickhouse: ReturnType<typeof clickhouseWith> = clickhouseWith(1);

    const result: HttpResult = await post(
      InstallationHealthActionKind.KillClickhouseMutation,
      { database: "oneuptime", table: "Log", mutation: "mutation_7'.txt" },
    );

    expect(result.status).toBe(200);
    expect(result.body).toEqual({
      kind: "kill-clickhouse-mutation",
      isDone: true,
      words: "Mutation {{mutation}} of {{database}}.{{table}} killed.",
      values: {
        mutation: "mutation_7'.txt",
        database: "oneuptime",
        table: "Log",
      },
    });
    expect(clickhouse.query.mock.calls[0]![0].query).toContain(
      "WHERE database = 'oneuptime' AND table = 'Log' AND mutation_id = 'mutation_7\\'.txt' AND is_done = 0 AND latest_fail_reason != ''",
    );
    expect(clickhouse.command).toHaveBeenCalledWith({
      query:
        "KILL MUTATION WHERE database = 'oneuptime' AND table = 'Log' AND mutation_id = 'mutation_7\\'.txt'",
    });
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.ClickHouseMutationKilled,
    );
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} killed mutation mutation_7'.txt of oneuptime.Log in ClickHouse from OneUptime Health.`,
    );
  });

  test("kills nothing once the mutation is no longer failing, and is told so", async () => {
    signInAs(true);
    licensed();
    const clickhouse: ReturnType<typeof clickhouseWith> = clickhouseWith(0);

    const result: HttpResult = await post(
      InstallationHealthActionKind.KillClickhouseMutation,
      { database: "oneuptime", table: "Log", mutation: "mutation_7.txt" },
    );

    expect(result.status).toBe(200);
    expect(result.body["isDone"]).toBe(false);
    expect(clickhouse.command).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("ends the PostgreSQL process they name only while it holds a lock another query waits on", async () => {
    signInAs(true);
    licensed();
    const postgres: ReturnType<typeof postgresWith> = postgresWith({
      blocking: true,
      ended: true,
    });

    const result: HttpResult = await post(
      InstallationHealthActionKind.TerminatePostgresBackend,
      { pid: "4242" },
    );

    expect(result.status).toBe(200);
    expect(result.body["isDone"]).toBe(true);
    expect(postgres.query.mock.calls[0]![0]).toContain("pg_blocking_pids");
    expect(postgres.query.mock.calls[0]![1]).toEqual([4242]);
    expect(postgres.query.mock.calls[1]).toEqual([
      "SELECT pg_terminate_backend($1::int) AS ended",
      [4242],
    ]);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.PostgresProcessEnded,
    );

    postgres.query.mockClear();
    rows = [];
    const notBlocking: ReturnType<typeof postgresWith> = postgresWith({
      blocking: false,
      ended: true,
    });

    const left: HttpResult = await post(
      InstallationHealthActionKind.TerminatePostgresBackend,
      { pid: 4242 },
    );

    expect(left.body["isDone"]).toBe(false);
    expect(notBlocking.query).toHaveBeenCalledTimes(1);
    expect(rows).toEqual([]);
  });

  test("is refused a process that is not named by its ID, or a mutation not named in full", async () => {
    signInAs(true);
    licensed();

    for (const [kind, body] of [
      [InstallationHealthActionKind.TerminatePostgresBackend, { pid: -1 }],
      [
        InstallationHealthActionKind.TerminatePostgresBackend,
        { pid: "1; DROP" },
      ],
      [InstallationHealthActionKind.TerminatePostgresBackend, {}],
      [
        InstallationHealthActionKind.KillClickhouseMutation,
        { database: "oneuptime", table: "Log" },
      ],
      [
        InstallationHealthActionKind.KillClickhouseMutation,
        { database: "oneuptime", table: "Log", mutation: "x".repeat(201) },
      ],
    ] as Array<[string, JSONObject]>) {
      expect((await post(kind, body)).status).toBe(400);
    }

    expect(confirm).not.toHaveBeenCalled();
  });
});

describe("which findings offer a fix, as this server reads it", () => {
  const answerWith: (
    findings: Array<{ id: string; values?: Record<string, string> }>,
  ) => InstallationHealthAnswer = (
    findings: Array<{ id: string; values?: Record<string, string> }>,
  ): InstallationHealthAnswer => {
    return {
      findings: findings.map(
        (finding: { id: string; values?: Record<string, string> }) => {
          return InstallationHealthUtil.finding({
            id: finding.id,
            level: InstallationHealthLevel.Warn,
            title: "A finding",
            words: "What it found.",
            fix: null,
            values: finding.values || {},
          });
        },
      ),
    } as unknown as InstallationHealthAnswer;
  };

  const readersOf: (
    overrides: Partial<InstallationHealthActionReaders>,
  ) => InstallationHealthActionReaders = (
    overrides: Partial<InstallationHealthActionReaders>,
  ): InstallationHealthActionReaders => {
    return {
      isClickhousePruningOn: jest.fn(async (): Promise<boolean> => {
        return false;
      }),
      isEmailSetUp: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
      countFailedJobs: jest.fn(async (): Promise<number> => {
        return 3;
      }),
      appliesMigrations: (): boolean => {
        return true;
      },
      isEncryptionSecretRotating: (): boolean => {
        return false;
      },
      ...overrides,
    };
  };

  test("reads nothing when no finding needs it", async () => {
    const readers: InstallationHealthActionReaders = readersOf({});

    const served: InstallationHealthAnswer =
      await withInstallationHealthActions(
        answerWith([{ id: InstallationHealthFindingId.MigrationsPending }]),
        readers,
      );

    expect(readers.isClickhousePruningOn).not.toHaveBeenCalled();
    expect(readers.isEmailSetUp).not.toHaveBeenCalled();
    expect(readers.countFailedJobs).not.toHaveBeenCalled();
    expect(served.findings[0]!.action?.kind).toBe(
      InstallationHealthActionKind.RerunPendingMigrations,
    );
  });

  test("offers each fix it read it can run, and none where a read failed", async () => {
    const answer: InstallationHealthAnswer = answerWith([
      { id: InstallationHealthFindingId.ClickhouseDisk },
      { id: "setup-email" },
      {
        id: InstallationHealthFindingId.BackgroundJobsFailing,
        values: { queue: "Worker" },
      },
    ]);

    const served: InstallationHealthAnswer =
      await withInstallationHealthActions(answer, readersOf({}));

    expect(
      served.findings.map(
        (finding: InstallationHealthFinding): string | undefined => {
          return finding.action?.kind;
        },
      ),
    ).toEqual([
      InstallationHealthActionKind.EnableClickhousePruning,
      InstallationHealthActionKind.SendTestEmail,
      InstallationHealthActionKind.RetryFailedJobs,
    ]);

    const failed: InstallationHealthAnswer =
      await withInstallationHealthActions(
        answer,
        readersOf({
          isClickhousePruningOn: async (): Promise<boolean> => {
            throw new Error("Connection terminated");
          },
          isEmailSetUp: async (): Promise<boolean> => {
            throw new Error("Connection terminated");
          },
          countFailedJobs: async (): Promise<number> => {
            throw new Error("Connection is closed.");
          },
        }),
      );

    expect(
      failed.findings.map((finding: { action?: unknown }) => {
        return finding.action;
      }),
    ).toEqual([undefined, undefined, undefined]);
  });

  test("offers to adopt ENCRYPTION_SECRET on its finding only while no rotation is under way (#13026)", async () => {
    const answer: InstallationHealthAnswer = answerWith([
      { id: InstallationHealthFindingId.EncryptionSecretMismatch },
    ]);

    const served: InstallationHealthAnswer =
      await withInstallationHealthActions(
        answer,
        readersOf({
          isEncryptionSecretRotating: (): boolean => {
            return false;
          },
        }),
      );

    expect(served.findings[0]!.action?.kind).toBe(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    const whileRotating: InstallationHealthAnswer =
      await withInstallationHealthActions(
        answer,
        readersOf({
          isEncryptionSecretRotating: (): boolean => {
            return true;
          },
        }),
      );

    expect(whileRotating.findings[0]!.action).toBeUndefined();
  });

  test("never offers to retry a queue OneUptime Health does not report on", async () => {
    const readers: InstallationHealthActionReaders = readersOf({});

    const served: InstallationHealthAnswer =
      await withInstallationHealthActions(
        answerWith([
          {
            id: InstallationHealthFindingId.BackgroundJobsFailing,
            values: { queue: "NotAQueue" },
          },
        ]),
        readers,
      );

    expect(readers.countFailedJobs).not.toHaveBeenCalled();
    expect(served.findings[0]!.action).toBeUndefined();
  });
});
