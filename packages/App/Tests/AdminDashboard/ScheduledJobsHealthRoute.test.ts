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
 * GET /api/admin/health/scheduled-jobs (#12929): every scheduled job this
 * server registers, with its schedule, its last run, how that ended, how
 * long it took and how many runs in a row failed - read from the record
 * each run leaves in Valkey, so it needs no OpenTelemetry exporter - for
 * OneUptime Health's Scheduled Jobs page, on every edition.
 *
 * Real HTTP through the real AdminHealth router and the real master-admin
 * middleware, with the session it reads and the records in Valkey stood
 * in for:
 *
 *   - only a master admin's own session reaches it;
 *   - the jobs come the worst first, each with what its runs say of it, a
 *     dispatched job with its dispatcher, an error with its secrets out;
 *   - jobs that could not be read say why, never that all is well.
 */

jest.mock("Common/Server/Utils/InstanceHealth/ScheduledJobRuns", () => {
  return {
    __esModule: true,
    ...(jest.requireActual(
      "Common/Server/Utils/InstanceHealth/ScheduledJobRuns",
    ) as Record<string, unknown>),
    default: { read: jest.fn() },
  };
});

import AdminHealthRouter from "../../API/AdminHealth";
import {
  getScheduledJobsAnswer,
  readScheduledJobsVerdict,
} from "../../API/AdminHealthScheduledJobs";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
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
import ScheduledJobRuns from "Common/Server/Utils/InstanceHealth/ScheduledJobRuns";
import logger from "Common/Server/Utils/Logger";
import Exception from "Common/Types/Exception/Exception";
import {
  ScheduledJobOutcome,
  ScheduledJobRunRecord,
  ScheduledJobState,
  ScheduledJobsAnswer,
  ScheduledJobsAnswerJob,
  ScheduledJobsNotCheckedReason,
} from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import { JSONObject } from "Common/Types/JSON";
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

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number, from?: Date) => string = (
  minutes: number,
  from: Date = NOW,
): string => {
  return new Date(from.getTime() - minutes * 60 * 1000).toISOString();
};

// A run that succeeded a minute before `from`.
function record(
  overrides: Partial<ScheduledJobRunRecord> = {},
  from: Date = NOW,
): ScheduledJobRunRecord {
  return {
    attemptedAt: minutesAgo(1, from),
    outcome: ScheduledJobOutcome.Success,
    startedAt: minutesAgo(1, from),
    finishedAt: minutesAgo(1, from),
    durationMs: 800,
    succeededAt: minutesAgo(1, from),
    failedAt: null,
    error: null,
    failuresInARow: 0,
    skipsInARow: 0,
    ...overrides,
  };
}

const readRecords: MockedFunction<typeof ScheduledJobRuns.read> = jest.mocked(
  ScheduledJobRuns.read,
);

// The jobs this process registered, as RunCron does.
function register(): void {
  JobDictionary.setScheduled({
    jobName: "DataRetention:DeleteOldLogs",
    schedule: "0 * * * *",
    queueName: "Worker",
    isCritical: false,
    dispatchedBy: null,
  });
  JobDictionary.setScheduled({
    jobName: "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
    schedule: "* * * * *",
    queueName: "WorkerCritical",
    isCritical: true,
    dispatchedBy: null,
  });
  JobDictionary.setScheduled({
    jobName: "OwnerNotifications:Monitor",
    schedule: "* * * * *",
    queueName: "WorkerNotifications",
    isCritical: false,
    dispatchedBy: "OwnerNotifications:Dispatch",
  });
}

function recordsOf(
  records: Record<string, ScheduledJobRunRecord>,
  recordsSince: string = minutesAgo(7 * 24 * 60),
): Awaited<ReturnType<typeof ScheduledJobRuns.read>> {
  return {
    records: new Map<string, ScheduledJobRunRecord>(Object.entries(records)),
    recordsSince,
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
    `${baseUrl}/api/admin/health/scheduled-jobs`,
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
  readRecords.mockReset();
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may read the scheduled jobs", () => {
  test("the route takes a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/scheduled-jobs";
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
    expect(readRecords).not.toHaveBeenCalled();
  });
});

describe("the scheduled jobs", () => {
  test("a server that runs none of the jobs' code says so, and reads nothing", async () => {
    const answer: ScheduledJobsAnswer = await getScheduledJobsAnswer(NOW);

    expect(answer).toEqual({
      isChecked: false,
      reason: ScheduledJobsNotCheckedReason.NoJobsHere,
      recordsSince: null,
      checkedAt: NOW.toISOString(),
      jobs: [],
    });
    expect(readRecords).not.toHaveBeenCalled();
    await expect(readScheduledJobsVerdict(NOW)).resolves.toBeNull();
  });

  test("records that could not be read say so, never that all is well", async () => {
    register();
    readRecords.mockResolvedValue(null);

    const answer: ScheduledJobsAnswer = await getScheduledJobsAnswer(NOW);

    expect(answer.isChecked).toBe(false);
    expect(answer.reason).toBe(ScheduledJobsNotCheckedReason.RecordsUnreadable);
    expect(answer.jobs).toEqual([]);
    await expect(readScheduledJobsVerdict(NOW)).resolves.toBeNull();
  });

  test("are listed for a master admin, the worst first, each with its schedule, record and dispatcher", async () => {
    // The route reads them as of the server's clock.
    const now: Date = new Date();

    register();
    readRecords.mockResolvedValue(
      recordsOf(
        {
          "DataRetention:DeleteOldLogs": record(
            {
              outcome: ScheduledJobOutcome.Failed,
              failedAt: minutesAgo(1, now),
              error:
                "could not connect: Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789",
              failuresInARow: 4,
            },
            now,
          ),
          "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions": record(
            {},
            now,
          ),
        },
        minutesAgo(2, now),
      ),
    );
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(true);
    expect(readRecords).toHaveBeenCalledWith(
      [
        "DataRetention:DeleteOldLogs",
        "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
        "OwnerNotifications:Monitor",
      ],
      expect.any(Date),
    );

    const jobs: Array<ScheduledJobsAnswerJob> = result.body[
      "jobs"
    ] as unknown as Array<ScheduledJobsAnswerJob>;

    expect(
      jobs.map((job: ScheduledJobsAnswerJob): [string, string] => {
        return [job.name, job.state];
      }),
    ).toEqual([
      ["DataRetention:DeleteOldLogs", ScheduledJobState.Failing],
      // No run recorded yet; its dispatcher is judged, never it.
      ["OwnerNotifications:Monitor", ScheduledJobState.NoRunYet],
      [
        "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
        ScheduledJobState.Ok,
      ],
    ]);

    expect(jobs[0]).toMatchObject({
      schedule: "0 * * * *",
      queue: "Worker",
      isCritical: false,
      dispatchedBy: null,
      intervalMs: 60 * 60 * 1000,
    });
    expect(jobs[0]?.record?.error).not.toContain("abcdefghijklmnop");
    expect(jobs[1]?.dispatchedBy).toBe("OwnerNotifications:Dispatch");
    expect(jobs[2]).toMatchObject({
      isCritical: true,
      queue: "WorkerCritical",
    });
  });

  test("give the doctor the jobs that keep failing and do not run", async () => {
    register();
    readRecords.mockResolvedValue(
      recordsOf({
        "DataRetention:DeleteOldLogs": record({
          outcome: ScheduledJobOutcome.Failed,
          failedAt: minutesAgo(1),
          error: "boom",
          failuresInARow: 3,
        }),
        "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions": record({
          attemptedAt: minutesAgo(30),
        }),
      }),
    );

    await expect(readScheduledJobsVerdict(NOW)).resolves.toEqual({
      notRunning: [
        {
          name: "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
          queue: "WorkerCritical",
          isCritical: true,
          since: minutesAgo(30),
        },
      ],
      failing: [
        {
          name: "DataRetention:DeleteOldLogs",
          queue: "Worker",
          isCritical: false,
          runs: 3,
          error: "boom",
        },
      ],
      skipped: [],
    });
  });

  test("say why a run failed in words, the word after a keyword too, with the secret out (#13393)", async () => {
    register();
    readRecords.mockResolvedValue(
      recordsOf({
        "DataRetention:DeleteOldLogs": record({
          outcome: ScheduledJobOutcome.Failed,
          failedAt: minutesAgo(1),
          error: MESSAGE_WITH_A_SECRET,
          failuresInARow: 1,
        }),
      }),
    );

    const answer: ScheduledJobsAnswer = await getScheduledJobsAnswer(NOW);
    const job: ScheduledJobsAnswerJob | undefined = answer.jobs.find(
      (entry: ScheduledJobsAnswerJob): boolean => {
        return entry.name === "DataRetention:DeleteOldLogs";
      },
    );

    expect(job?.record?.error).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
  });
});
