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
 * POST /api/admin/health/queues/<queue>/failed-jobs/retry and /discard
 * (#12933): a master admin retries or discards the failed jobs a queue
 * keeps - every one, or those of one job - from OneUptime Health, on every
 * edition, and each use is recorded in OneUptime Health > Instance Logs.
 *
 * Real HTTP through the real AdminHealth router, the real master-admin
 * middleware and the real audit, with the session it reads, the queues and
 * the Instance Logs table stood in for:
 *
 *   - only a master admin's own session reaches them, never the master API
 *     key, and anyone else changes nothing;
 *   - only the queues OneUptime Health reports on, and a job named as text;
 *   - each answers what it did, and records who did it;
 *   - an entry Postgres cannot take is logged, and the jobs are retried all
 *     the same.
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

import AdminHealthRouter from "../../API/AdminHealth";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueFailedJobs from "Common/Server/Infrastructure/QueueFailedJobs";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Exception from "Common/Types/Exception/Exception";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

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
const discard: MockedFunction<typeof QueueFailedJobs.discard> = jest.mocked(
  QueueFailedJobs.discard,
);

let httpServer: Server;
let baseUrl: string = "";
let rows: Array<InstanceHealthLog>;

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

const post: (data: {
  queue: string;
  action: "retry" | "discard";
  body?: JSONObject;
}) => Promise<HttpResult> = async (data: {
  queue: string;
  action: "retry" | "discard";
  body?: JSONObject;
}): Promise<HttpResult> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health/queues/${encodeURIComponent(data.queue)}/failed-jobs/${data.action}`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(data.body || {}),
    },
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
  rows = [];
  retry.mockReset();
  discard.mockReset();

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

describe("who may retry or discard failed jobs", () => {
  test("each route takes a master admin's session only, never the master API key", () => {
    for (const action of ["retry", "discard"]) {
      const layers: Array<RouteLayer> = (
        AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
      ).stack.filter((layer: RouteLayer): boolean => {
        return layer.route?.path === `/queues/:queueName/failed-jobs/${action}`;
      });

      expect(layers).toHaveLength(1);
      expect(layers[0]?.route?.methods).toEqual({ post: true });
      expect(layers[0]?.route?.stack[0]?.handle).toBe(
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      );
    }
  });

  test("a user who is not a master admin is refused, and nothing is retried, discarded or recorded", async () => {
    signInAs(false);

    for (const action of ["retry", "discard"] as const) {
      const result: HttpResult = await post({
        queue: QueueName.AuditLogWrite,
        action: action,
      });

      expect(result.status).toBe(422);
    }

    expect(retry).not.toHaveBeenCalled();
    expect(discard).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });
});

describe("a master admin", () => {
  test("retries every failed job of the audit log's queue, is told how many, and Instance Logs records who did it", async () => {
    retry.mockResolvedValue(12);
    signInAs(true);

    const result: HttpResult = await post({
      queue: QueueName.AuditLogWrite,
      action: "retry",
    });

    expect(result.status).toBe(200);
    expect(result.body).toEqual({
      queue: "AuditLogWrite",
      job: null,
      action: "retry",
      count: 12,
    });
    expect(retry).toHaveBeenCalledWith({
      queueName: QueueName.AuditLogWrite,
      jobName: null,
    });
    expect(discard).not.toHaveBeenCalled();

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.FailedJobsRetried,
    );
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} retried 12 failed jobs of the AuditLogWrite queue: each runs once more.`,
    );
  });

  test("discards the failed jobs of the one job named", async () => {
    discard.mockResolvedValue(2);
    signInAs(true);

    const result: HttpResult = await post({
      queue: QueueName.Workflow,
      action: "discard",
      body: { job: "RunWorkflow:<id>" },
    });

    expect(result.status).toBe(200);
    expect(result.body).toEqual({
      queue: "Workflow",
      job: "RunWorkflow:<id>",
      action: "discard",
      count: 2,
    });
    expect(discard).toHaveBeenCalledWith({
      queueName: QueueName.Workflow,
      jobName: "RunWorkflow:<id>",
    });
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.FailedJobsDiscarded,
    );
  });

  test("is refused a queue OneUptime Health does not report on, and a job that is not named as text", async () => {
    signInAs(true);

    const unknown: HttpResult = await post({
      queue: "NotAQueue",
      action: "retry",
    });

    expect(unknown.status).toBe(400);
    expect(String(unknown.body["message"])).toMatch(
      /^OneUptime Health reports on no queue named NotAQueue\. Name one of its queues: Workflow, Worker, .*AuditLogWrite\.$/,
    );

    for (const job of [42, "   ", "x".repeat(121), ["RunWorkflow:<id>"]]) {
      const result: HttpResult = await post({
        queue: QueueName.Workflow,
        action: "discard",
        body: { job: job } as JSONObject,
      });

      expect(result.status).toBe(400);
    }

    expect(retry).not.toHaveBeenCalled();
    expect(discard).not.toHaveBeenCalled();
    expect(rows).toEqual([]);
  });

  test("is told the jobs were retried when Instance Logs cannot take the entry, and the server's log says so", async () => {
    retry.mockResolvedValue(3);
    jest
      .spyOn(InstanceHealthLogService, "create")
      .mockRejectedValue(new Error("Connection terminated"));
    signInAs(true);

    const result: HttpResult = await post({
      queue: QueueName.Worker,
      action: "retry",
    });

    expect(result.status).toBe(200);
    expect(result.body["count"]).toBe(3);
    expect(logger.error).toHaveBeenCalledWith(
      "Could not record in OneUptime Health > Instance Logs that the failed jobs of the Worker queue were retried: the server's log above says so.",
    );
  });

  test("is told what refused the retry when the queue cannot be read, and nothing is recorded", async () => {
    retry.mockRejectedValue(new Error("Connection is closed."));
    signInAs(true);

    const result: HttpResult = await post({
      queue: QueueName.Worker,
      action: "retry",
    });

    expect(result.status).toBe(500);
    expect(rows).toEqual([]);
  });
});
