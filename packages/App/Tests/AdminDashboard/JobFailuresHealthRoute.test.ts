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
import type { MockedFunction } from "jest-mock";
import { AddressInfo } from "net";

/*
 * GET /api/admin/health/job-failures (#12932): the background jobs that
 * failed in the last hour, by queue and name - the jobs that remove
 * themselves when done too - with when each first and last failed and why
 * it last did, for Background Queues on every edition. And each queue's
 * failures in the queue stats, which the doctor and the Enterprise queue
 * pages judge a queue by.
 *
 * Real HTTP through the real AdminHealth router and the real master-admin
 * middleware, with the session it reads and the counts in Valkey stood in
 * for:
 *
 *   - only a master admin's own session reaches it;
 *   - the jobs come as counted, each reason with its secrets out, never a
 *     job's data;
 *   - counts that could not be read say so, never that none failed;
 *   - each job says how many failed jobs of it its queue keeps, to retry
 *     or discard (#12933): none for a job that removes itself when done,
 *     unknown when they could not be counted;
 *   - the queue stats carry each queue's failures, read once for every
 *     queue, and the doctor names a queue failing now from them.
 */

jest.mock("Common/Server/Utils/InstanceHealth/QueueJobFailures", () => {
  return {
    __esModule: true,
    default: { read: jest.fn(), readQueues: jest.fn() },
  };
});

jest.mock("Common/Server/Infrastructure/QueueFailedJobs", () => {
  return {
    __esModule: true,
    default: { countKeptByName: jest.fn() },
  };
});

import AdminHealthRouter, {
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import {
  getQueueStats,
  SUPPORT_QUEUE_NAMES,
} from "../../API/AdminHealthProbes";
import Queue, {
  QueueName,
  QueueStats,
} from "Common/Server/Infrastructure/Queue";
import QueueFailedJobs from "Common/Server/Infrastructure/QueueFailedJobs";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import QueueJobFailures from "Common/Server/Utils/InstanceHealth/QueueJobFailures";
import logger from "Common/Server/Utils/Logger";
import Exception from "Common/Types/Exception/Exception";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthQueueFailures,
  QueueJobFailureGroup,
} from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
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

const readJobs: MockedFunction<typeof QueueJobFailures.read> = jest.mocked(
  QueueJobFailures.read,
);
const readQueues: MockedFunction<typeof QueueJobFailures.readQueues> =
  jest.mocked(QueueJobFailures.readQueues);
const countKept: MockedFunction<typeof QueueFailedJobs.countKeptByName> =
  jest.mocked(QueueFailedJobs.countKeptByName);

const SECRET_REASON: string =
  "webhook refused: Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789";

function failed(
  overrides: Partial<QueueJobFailureGroup> = {},
): QueueJobFailureGroup {
  return {
    queue: "WorkerNotifications",
    job: "Incident:SendNotificationToSubscribers",
    lastHour: 58,
    lastFifteenMinutes: 14,
    firstAt: "2026-12-04T11:41:00.000Z",
    lastAt: "2026-12-04T12:39:41.000Z",
    reason: SECRET_REASON,
    ...overrides,
  };
}

let httpServer: Server;
let baseUrl: string = "";

const signInAs: (requestSession: RequestSession) => void = (
  requestSession: RequestSession,
): void => {
  jest
    .spyOn(UserMiddleware, "readRequestSession")
    .mockResolvedValue(requestSession);
};

const masterAdmin: (isMasterAdmin: boolean) => RequestSession = (
  isMasterAdmin: boolean,
): RequestSession => {
  return {
    kind: "user",
    session: {
      userId: ObjectID.generate(),
      email: "admin@example.com",
      name: "Admin",
      isMasterAdmin,
    },
  } as unknown as RequestSession;
};

const get: () => Promise<{
  status: number;
  body: JSONObject;
}> = async (): Promise<{ status: number; body: JSONObject }> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health/job-failures`,
    { method: "GET" },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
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
  readJobs.mockReset();
  readQueues.mockReset();
  countKept.mockReset();
  countKept.mockResolvedValue(new Map<string, number>());
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may read the failed jobs", () => {
  test("the route takes a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/job-failures";
    });

    expect(layers).toHaveLength(1);
    expect(layers[0]?.route?.methods).toEqual({ get: true });
    expect(layers[0]?.route?.stack[0]?.handle).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    );
  });

  test("a user who is not a master admin is refused, and nothing is read", async () => {
    signInAs(masterAdmin(false));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(422);
    expect(readJobs).not.toHaveBeenCalled();
  });
});

describe("the background jobs that failed in the last hour", () => {
  test("are listed for a master admin from every queue, each reason with its secrets out, never a job's data", async () => {
    readJobs.mockResolvedValue([
      failed(),
      failed({
        queue: "RecordCreatedFollowUp",
        job: "RecordStateChangeFollowUp",
        lastHour: 3,
        lastFifteenMinutes: 0,
        reason: "Monitor not found",
      }),
    ]);
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(true);
    expect(readJobs).toHaveBeenCalledWith(
      SUPPORT_QUEUE_NAMES,
      expect.any(Date),
    );

    const jobs: Array<JSONObject> = result.body[
      "jobs"
    ] as unknown as Array<JSONObject>;

    expect(
      jobs.map((job: JSONObject): unknown => {
        return [job["queue"], job["job"], job["lastHour"]];
      }),
    ).toEqual([
      ["WorkerNotifications", "Incident:SendNotificationToSubscribers", 58],
      ["RecordCreatedFollowUp", "RecordStateChangeFollowUp", 3],
    ]);
    expect(String(jobs[0]?.["reason"])).toContain("webhook refused");
    expect(String(jobs[0]?.["reason"])).not.toContain(
      "abcdefghijklmnopqrstuvwxyz0123456789",
    );
    expect(Object.keys(jobs[0] || {}).sort()).toEqual([
      "firstAt",
      "job",
      "kept",
      "lastAt",
      "lastFifteenMinutes",
      "lastHour",
      "queue",
      "reason",
    ]);
  });

  test("each says how many failed jobs of it its queue keeps: none for a job that removes itself when done", async () => {
    readJobs.mockResolvedValue([
      failed(),
      failed({ job: "Incident:SendNotificationToOnCall" }),
      failed({
        queue: "RecordCreatedFollowUp",
        job: "RecordStateChangeFollowUp",
      }),
    ]);
    countKept.mockImplementation(
      async (queueName: QueueName): Promise<Map<string, number>> => {
        return queueName === QueueName.WorkerNotifications
          ? new Map<string, number>([
              ["Incident:SendNotificationToSubscribers", 3],
            ])
          : new Map<string, number>();
      },
    );
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();
    const jobs: Array<JSONObject> = result.body[
      "jobs"
    ] as unknown as Array<JSONObject>;

    expect(
      jobs.map((job: JSONObject): unknown => {
        return [job["job"], job["kept"]];
      }),
    ).toEqual([
      ["Incident:SendNotificationToSubscribers", 3],
      ["Incident:SendNotificationToOnCall", 0],
      ["RecordStateChangeFollowUp", 0],
    ]);
    // Once for each queue listed, and for no other.
    expect(
      countKept.mock.calls
        .map((call: [QueueName]): string => {
          return call[0];
        })
        .sort(),
    ).toEqual([QueueName.RecordCreatedFollowUp, QueueName.WorkerNotifications]);
  });

  test("whose kept failed jobs could not be counted are listed, with how many unknown", async () => {
    readJobs.mockResolvedValue([failed()]);
    countKept.mockRejectedValue(new Error("Connection is closed."));
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();
    const jobs: Array<JSONObject> = result.body[
      "jobs"
    ] as unknown as Array<JSONObject>;

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(true);
    expect(jobs).toHaveLength(1);
    expect(jobs[0]?.["kept"]).toBeNull();
  });

  test("that could not be counted say so, never that none failed", async () => {
    readJobs.mockResolvedValue(null);
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(false);
    expect(result.body["jobs"]).toEqual([]);
  });

  test("say why in words, the word after a keyword too, with the secret out (#13393)", async () => {
    readJobs.mockResolvedValue([failed({ reason: MESSAGE_WITH_A_SECRET })]);
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();
    const jobs: Array<JSONObject> = result.body[
      "jobs"
    ] as unknown as Array<JSONObject>;

    expect(jobs[0]?.["reason"]).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
  });
});

describe("each queue's failures in the queue stats", () => {
  const STATS: QueueStats = {
    waiting: 0,
    active: 0,
    completed: 5,
    failed: 1,
    delayed: 0,
    scheduled: 0,
    repeatable: 0,
    total: 6,
  };

  test("are read once for every queue, with the latest reason's secrets out, and none for a quiet queue", async () => {
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue(STATS);
    readQueues.mockResolvedValue(
      new Map<string, InstallationHealthQueueFailures>([
        [
          QueueName.WorkerNotifications,
          {
            lastFifteenMinutes: 14,
            lastHour: 58,
            lastAt: "2026-12-04T12:39:41.000Z",
            job: "Incident:SendNotificationToSubscribers",
            reason: SECRET_REASON,
          },
        ],
      ]),
    );

    const stats: JSONArray = await getQueueStats();

    expect(readQueues).toHaveBeenCalledTimes(1);
    expect(readQueues).toHaveBeenCalledWith(SUPPORT_QUEUE_NAMES);

    const row: (name: QueueName) => JSONObject = (
      name: QueueName,
    ): JSONObject => {
      return stats.find((entry: unknown): boolean => {
        return (entry as JSONObject)["name"] === name;
      }) as JSONObject;
    };

    const notifications: JSONObject = row(QueueName.WorkerNotifications)[
      "recentFailures"
    ] as JSONObject;

    expect(notifications["lastFifteenMinutes"]).toBe(14);
    expect(notifications["job"]).toBe("Incident:SendNotificationToSubscribers");
    expect(String(notifications["reason"])).not.toContain(
      "abcdefghijklmnopqrstuvwxyz0123456789",
    );
    // A queue the counts do not name: unknown, as it was not read.
    expect(row(QueueName.Worker)["recentFailures"]).toBeNull();
  });

  test("that could not be read are null for every queue", async () => {
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue(STATS);
    readQueues.mockResolvedValue(null);

    const stats: JSONArray = await getQueueStats();

    for (const entry of stats) {
      expect((entry as JSONObject)["recentFailures"]).toBeNull();
    }
  });

  test("say why in words, as does a queue whose counts could not be read, each with the secret out (#13393)", async () => {
    jest
      .spyOn(Queue, "getQueueStats")
      .mockRejectedValue(new Error(MESSAGE_WITH_A_SECRET));
    readQueues.mockResolvedValue(
      new Map<string, InstallationHealthQueueFailures>([
        [
          QueueName.WorkerNotifications,
          {
            lastFifteenMinutes: 1,
            lastHour: 1,
            lastAt: "2026-12-04T12:39:41.000Z",
            job: "Incident:SendNotificationToSubscribers",
            reason: MESSAGE_WITH_A_SECRET,
          },
        ],
      ]),
    );

    const stats: JSONArray = await getQueueStats();
    const notifications: JSONObject = stats.find((entry: unknown): boolean => {
      return (entry as JSONObject)["name"] === QueueName.WorkerNotifications;
    }) as JSONObject;

    expect((notifications["recentFailures"] as JSONObject)["reason"]).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
    expect(notifications["error"]).toBe(true);
    expect(notifications["errorMessage"]).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
  });
});

describe("the doctor", () => {
  // Every reader the doctor needs, answering a healthy server.
  const readers: (
    queues: JSONArray,
    isEnterpriseEdition?: boolean,
  ) => InstallationHealthReaders = (
    queues: JSONArray,
    isEnterpriseEdition?: boolean,
  ): InstallationHealthReaders => {
    return {
      isPostgresConnected: async (): Promise<boolean> => {
        return true;
      },
      isClickhouseConnected: async (): Promise<boolean> => {
        return true;
      },
      isValkeyConnected: async (): Promise<boolean> => {
        return true;
      },
      migrations: async (): Promise<JSONObject> => {
        return {};
      },
      clickhouseDisks: async (): Promise<
        InstallationHealthFacts["clickhouseDisks"]
      > => {
        return [];
      },
      queues: async (): Promise<JSONArray> => {
        return queues;
      },
      ...(isEnterpriseEdition !== undefined
        ? {
            isEnterpriseEdition: (): boolean => {
              return isEnterpriseEdition;
            },
          }
        : {}),
      latestVersion: async (): Promise<string | null> => {
        return null;
      },
      serverSetup: async (): Promise<never> => {
        throw new Error("not asked here");
      },
      serverProducts: async (): Promise<never> => {
        throw new Error("not asked here");
      },
      globalProbesBehind: async (): Promise<[]> => {
        return [];
      },
      probeWorkRefusals: async (): Promise<null> => {
        return null;
      },
    } as unknown as InstallationHealthReaders;
  };

  const FAILING_ROW: JSONObject = {
    name: "WorkerNotifications",
    waiting: 0,
    workers: 2,
    overdue: 0,
    recentFailures: {
      lastFifteenMinutes: 14,
      lastHour: 58,
      lastAt: "2026-12-04T12:39:41.000Z",
      job: "Incident:SendNotificationToSubscribers",
      reason: "SMTP connection refused",
    },
  };

  test("names a queue failing now, its job and reason, linked on the Community Edition to Background Queues, which lists them", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers([FAILING_ROW], false),
    );

    expect(facts.isEnterpriseEdition).toBe(false);
    expect(facts.queues[0]?.failures).toEqual(FAILING_ROW["recentFailures"]);

    const failing: InstallationHealthFinding | undefined =
      InstallationHealthUtil.evaluate(facts).find(
        (finding: InstallationHealthFinding): boolean => {
          return (
            finding.id === InstallationHealthFindingId.BackgroundJobsFailing
          );
        },
      );

    expect(failing?.sentence).toBe(
      "14 jobs failed in the WorkerNotifications queue in the last 15 minutes. The latest, Incident:SendNotificationToSubscribers, failed with: SMTP connection refused",
    );
    // The page that lists the jobs that failed on every edition (#13558).
    expect(failing?.adminPath).toBe("/admin/health/queues");
  });

  test("links to Background Queues on the Enterprise Edition", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers([FAILING_ROW], true),
    );

    expect(
      InstallationHealthUtil.evaluate(facts).find(
        (finding: InstallationHealthFinding): boolean => {
          return (
            finding.id === InstallationHealthFindingId.BackgroundJobsFailing
          );
        },
      )?.adminPath,
    ).toBe("/admin/health/queues");
  });

  test("names the audit log entries ClickHouse could not store, from the failed jobs the audit log's queue keeps (#12933)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers(
        [
          { name: "Worker", waiting: 0, workers: 2, overdue: 0, failed: 40 },
          {
            name: "AuditLogWrite",
            waiting: 0,
            workers: 2,
            overdue: 0,
            failed: 7,
          },
          // A queue whose stats could not be read: no count.
          { name: "Telemetry", workers: 2, overdue: 0, error: true },
        ],
        false,
      ),
    );

    expect(facts.queues[0]?.failed).toBe(40);
    expect(facts.queues[1]?.failed).toBe(7);
    expect(facts.queues[2]).not.toHaveProperty("failed");

    const notStored: InstallationHealthFinding | undefined =
      InstallationHealthUtil.evaluate(facts).find(
        (finding: InstallationHealthFinding): boolean => {
          return (
            finding.id === InstallationHealthFindingId.AuditLogEntriesNotStored
          );
        },
      );

    expect(notStored?.sentence).toBe(
      "At least 7 audit log entries could not be stored in ClickHouse. Each is kept until it is retried or discarded.",
    );
    // The overview, whose finding offers Retry and Discard.
    expect(notStored?.adminPath).toBe("/admin/health");
  });

  test("leaves the failures out of a row that does not carry them, and says nothing of failures not read", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers([
        { name: "Worker", waiting: 0, workers: 2, overdue: 0 },
        { ...FAILING_ROW, recentFailures: null },
      ]),
    );

    expect(facts.queues[0]).not.toHaveProperty("failures");
    expect(facts.queues[1]?.failures).toBeNull();
    expect(facts).not.toHaveProperty("isEnterpriseEdition");
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): string => {
          return finding.id;
        },
      ),
    ).not.toContain(InstallationHealthFindingId.BackgroundJobsFailing);
  });
});
