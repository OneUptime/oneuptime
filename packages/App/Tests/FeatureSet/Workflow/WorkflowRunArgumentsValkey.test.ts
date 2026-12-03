/*
 * A RUN'S VALUES KEPT OUT OF ITS QUEUE JOB, AGAINST A REAL VALKEY (#12155).
 *
 * Real Valkey and real BullMQ: QueueWorkflow queues a run as a webhook does,
 * and what the queue holds for it is read straight from Valkey. Only the
 * database is faked: an in-memory run log behind WorkflowLogService. The
 * Workflow queue is renamed, so parallel Jest workers sharing one Valkey
 * cannot touch each other's jobs.
 *
 * It needs Valkey: CI's test-setup.sh starts one, and `npm test` exports its
 * settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/FeatureSet/Workflow/WorkflowRunArgumentsValkey.test.ts
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("Common/Server/Infrastructure/Queue");
  actual.QueueName["Workflow"] =
    `WorkflowRunArgumentsTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

type Row = Record<string, any>;
const runLogs: Map<string, Row> = new Map();
let nextRunLog: number = 0;

jest.mock("Common/Server/Services/WorkflowService", () => {
  const { default: ObjectID } = jest.requireActual("Common/Types/ObjectID") as {
    default: new (id: string) => unknown;
  };
  return {
    __esModule: true,
    default: {
      findOneById: async (a: { id: { toString: () => string } }) => {
        return {
          _id: a.id.toString(),
          id: a.id,
          isEnabled: true,
          isArchived: false,
          projectId: new ObjectID("12155000-0000-4000-8000-0000000000a1"),
          repeatableJobKey: null,
        };
      },
      updateOneById: async () => {
        return undefined;
      },
    },
  };
});
jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getCurrentPlan: async () => {
        return { plan: null, isSubscriptionUnpaid: false };
      },
      isProjectBlocked: async () => {
        return false;
      },
    },
  };
});
jest.mock("Common/Server/Services/WorkflowLogService", () => {
  const { default: ObjectID } = jest.requireActual("Common/Types/ObjectID") as {
    default: new (id: string) => { toString: () => string };
  };
  return {
    __esModule: true,
    default: {
      create: async (a: { data: Row }) => {
        nextRunLog++;
        const id: string = `12155000-0000-4000-8000-${String(nextRunLog).padStart(12, "0")}`;
        const row: Row = {
          ...a.data,
          _id: id,
          id: new ObjectID(id),
          triggerValues: a.data["triggerValues"],
        };
        runLogs.set(id, row);
        return row;
      },
      findOneById: async (a: { id: { toString: () => string } }) => {
        return runLogs.get(a.id.toString()) || null;
      },
    },
  };
});

import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import {
  RunArgumentsKeptOn,
  RunProps,
} from "Common/Server/Types/Workflow/Workflow";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import RunWorkflowJob from "../../../FeatureSet/Workflow/Services/RunWorkflowJob";
import { getRunPropsFromJobData } from "../../../FeatureSet/Workflow/Utils/WorkflowRunJob";
import WorkflowRunArguments, {
  RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
  RUN_ARGUMENTS_NAMESPACE,
  RUN_ARGUMENTS_TTL_SECONDS,
} from "../../../FeatureSet/Workflow/Utils/WorkflowRunArguments";

jest.setTimeout(120_000);

const WORKFLOW_ID: ObjectID = new ObjectID(
  "12155000-0000-4000-8000-0000000000b1",
);

const DAY_MS: number = 24 * 60 * 60 * 1000;
const KB: number = 1024;

// A webhook's delivery whose JSON is about `bytes` long.
function delivery(bytes: number): JSONObject {
  return {
    "request-headers": { "content-type": "application/json" },
    "request-params": {},
    "request-body": { alert: "Disk full on db-1", padding: "x".repeat(bytes) },
  };
}

function client(): ClientType {
  return Redis.getClient()!;
}

function jobKey(jobId: string): string {
  return `bull:${QueueName.Workflow}:${jobId}`;
}

// The run QueueWorkflow queued last, as the Workflow queue holds it.
async function lastQueuedRun(): Promise<{
  runLogId: string;
  data: JSONObject;
  // What Valkey holds for the job: its hash, every field of it.
  hashBytes: number;
}> {
  const runLogId: string = `12155000-0000-4000-8000-${String(nextRunLog).padStart(12, "0")}`;
  const job: { data: JSONObject } | undefined = await Queue.getQueue(
    QueueName.Workflow,
  ).getJob(runLogId);
  const hash: Record<string, string> = await client().hgetall(jobKey(runLogId));

  return {
    runLogId: runLogId,
    data: job!.data,
    hashBytes: Object.entries(hash).reduce(
      (total: number, [field, value]: [string, string]) => {
        return (
          total +
          Buffer.byteLength(field, "utf8") +
          Buffer.byteLength(value, "utf8")
        );
      },
      0,
    ),
  };
}

async function markKeptOutSince(msAgo: number): Promise<void> {
  await GlobalCache.setString(
    RUN_ARGUMENTS_NAMESPACE,
    RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
    String(Date.now() - msAgo),
    { expiresInSeconds: 60 * 60 },
  );
  WorkflowRunArguments.resetKeptOutCheck();
}

async function queueRun(values: JSONObject): Promise<void> {
  await QueueWorkflow.addWorkflowToQueue({
    workflowId: WORKFLOW_ID,
    returnValues: values,
  });
}

describe("a run's values kept out of its queue job (real Valkey)", () => {
  beforeAll(async () => {
    await Redis.connect();
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  afterEach(async () => {
    jest.restoreAllMocks();
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
    for (const runLogId of runLogs.keys()) {
      await GlobalCache.deleteKey(RUN_ARGUMENTS_NAMESPACE, runLogId);
    }
    await GlobalCache.deleteKey(
      RUN_ARGUMENTS_NAMESPACE,
      RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
    );
    WorkflowRunArguments.resetKeptOutCheck();
  });

  afterAll(async () => {
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
    await Queue.getQueue(QueueName.Workflow).close();
    await Redis.disconnect();
  });

  test("a 2 MB webhook delivery: its job holds under 2 KB, and every byte waits in Valkey until the run has run", async () => {
    await markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = delivery(2 * 1024 * KB);

    await queueRun(values);

    const queued: { runLogId: string; data: JSONObject; hashBytes: number } =
      await lastQueuedRun();
    expect(queued.hashBytes).toBeLessThan(2 * KB);
    expect(queued.data["data"]).toEqual({});
    expect(queued.data["argumentsKeptOn"]).toBe(RunArgumentsKeptOn.Valkey);

    // The run reads them back, whole.
    await expect(
      WorkflowRunArguments.read({
        workflowLogId: new ObjectID(queued.runLogId),
        keptOn: RunArgumentsKeptOn.Valkey,
      }),
    ).resolves.toEqual(values);
    const ttl: number = await client().ttl(
      `${RUN_ARGUMENTS_NAMESPACE}-${queued.runLogId}`,
    );
    expect(ttl).toBeGreaterThan(RUN_ARGUMENTS_TTL_SECONDS - 60);
    expect(ttl).toBeLessThanOrEqual(RUN_ARGUMENTS_TTL_SECONDS);

    // The worker runs the job, and the values kept for it are deleted.
    const ran: Array<RunProps> = [];
    jest
      .spyOn(RunWorkflow.prototype, "runWorkflow")
      .mockImplementation(async (runProps: RunProps): Promise<void> => {
        ran.push(runProps);
      });

    await RunWorkflowJob.run(getRunPropsFromJobData(queued.data, 30_000));

    expect(ran).toHaveLength(1);
    expect(ran[0]!.argumentsKeptOn).toBe(RunArgumentsKeptOn.Valkey);
    expect(ran[0]!.workflowLogId?.toString()).toBe(queued.runLogId);
    expect(
      await client().exists(`${RUN_ARGUMENTS_NAMESPACE}-${queued.runLogId}`),
    ).toBe(0);
  });

  test("a run that fails still has its values deleted", async () => {
    await markKeptOutSince(2 * DAY_MS);
    await queueRun(delivery(2 * 1024 * KB));
    const queued: { runLogId: string; data: JSONObject; hashBytes: number } =
      await lastQueuedRun();
    jest
      .spyOn(RunWorkflow.prototype, "runWorkflow")
      .mockRejectedValue(new Error("The database went away."));

    await expect(
      RunWorkflowJob.run(getRunPropsFromJobData(queued.data, 30_000)),
    ).rejects.toThrow("The database went away.");

    expect(
      await client().exists(`${RUN_ARGUMENTS_NAMESPACE}-${queued.runLogId}`),
    ).toBe(0);
  });

  test("a 512 KB delivery: its job holds none of it, and nothing is written to Valkey, as its log row keeps it", async () => {
    await markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = delivery(512 * KB);

    await queueRun(values);

    const queued: { runLogId: string; data: JSONObject; hashBytes: number } =
      await lastQueuedRun();
    expect(queued.hashBytes).toBeLessThan(2 * KB);
    expect(queued.data["argumentsKeptOn"]).toBe(RunArgumentsKeptOn.RunLog);
    expect(
      await client().exists(`${RUN_ARGUMENTS_NAMESPACE}-${queued.runLogId}`),
    ).toBe(0);
    // Run again reads the same row, as before.
    expect(JSON.parse(runLogs.get(queued.runLogId)!["triggerValues"])).toEqual(
      values,
    );
    expect(runLogs.get(queued.runLogId)!["canRunAgain"]).toBe(true);
    await expect(
      WorkflowRunArguments.read({
        workflowLogId: new ObjectID(queued.runLogId),
        keptOn: RunArgumentsKeptOn.RunLog,
      }),
    ).resolves.toEqual(values);
  });

  test("a 100 KB delivery: its job carries it, as before", async () => {
    await markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = delivery(100 * KB);

    await queueRun(values);

    const queued: { runLogId: string; data: JSONObject; hashBytes: number } =
      await lastQueuedRun();
    expect(queued.data["data"]).toEqual(values);
    expect(queued.data["argumentsKeptOn"]).toBeUndefined();
  });

  test("within a day of the first large run: its job carries every byte, as a server of the release before reads it", async () => {
    const values: JSONObject = delivery(2 * 1024 * KB);

    await queueRun(values);

    const queued: { runLogId: string; data: JSONObject; hashBytes: number } =
      await lastQueuedRun();
    expect(queued.data["data"]).toEqual(values);
    expect(queued.data["argumentsKeptOn"]).toBeUndefined();
    expect(queued.hashBytes).toBeGreaterThan(2 * 1024 * KB);
    // That run marked the time; a day later jobs leave their values out.
    const since: string | null = await GlobalCache.getString(
      RUN_ARGUMENTS_NAMESPACE,
      RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
    );
    expect(Math.abs(Date.now() - Number(since))).toBeLessThan(60_000);
  });
});
