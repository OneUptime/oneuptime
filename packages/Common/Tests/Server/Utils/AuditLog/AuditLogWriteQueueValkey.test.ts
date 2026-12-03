/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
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
import { Job, Worker } from "bullmq";
import type { Mock } from "jest-mock";

/*
 * AUDIT LOG ENTRIES OUTLIVE THE SERVER THAT QUEUED THEM (#12230), against a
 * real Valkey and real BullMQ.
 *
 * An audited change hands its entries to the AuditLogWrite queue and
 * returns, and a worker stores them. Once add() has returned, the entries
 * are Valkey's: here the server that queued them takes no part after that.
 * A worker of its own, on connections of its own, as another server's
 * would be, stores them as they were queued. A job ClickHouse refuses is
 * tried again, a stored one is gone from Valkey, and one that fails every
 * try is kept with the failed jobs. What a worker stores is
 * AuditLogService.insertJsonRows' (here a stand-in); that a queued row
 * lands in ClickHouse as the create's INSERT writes it is the App's
 * AuditLogWriteQueueClickhouse.test.ts.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite hands Queue the real one, from its CommonJS build, and
 * resolves packages as Node does (the options above), as
 * WorkflowQueueRetentionValkey.test.ts does. The queue is renamed, so
 * parallel Jest workers sharing one Valkey cannot take each other's jobs.
 *
 * It needs Valkey: CI's test-setup.sh starts one, and `npm test` exports its
 * settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16923:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16923 \
 *     npx jest Tests/Server/Utils/AuditLog/AuditLogWriteQueueValkey.test.ts
 */

jest.mock("bullmq", () => {
  return jest.requireActual("bullmq/dist/cjs/index.js");
});

jest.mock("../../../../Server/Utils/Logger");

jest.mock("../../../../Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("../../../../Server/Infrastructure/Queue") as {
    default: unknown;
    QueueName: Record<string, string>;
  };
  actual.QueueName["AuditLogWrite"] =
    `AuditLogWriteTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

const insertJsonRowsMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();

jest.mock("../../../../Server/Services/AuditLogService", () => {
  return {
    __esModule: true,
    default: {
      insertJsonRows: (...args: Array<unknown>): unknown => {
        return insertJsonRowsMock(...args);
      },
    },
  };
});

import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis from "../../../../Server/Infrastructure/Redis";
import AuditLogWriteQueue from "../../../../Server/Utils/AuditLog/AuditLogWriteQueue";
import AuditLog from "../../../../Models/AnalyticsModels/AuditLog";
import AuditLogAction from "../../../../Types/AuditLog/AuditLogAction";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

jest.setTimeout(120_000);

const PROJECT: ObjectID = new ObjectID("12230000-0000-4000-8000-0000000000f1");

// How a worker writes when it stored an entry: a ClickHouse DateTime.
const STORED_AT_TEXT: RegExp = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/;

const originalAttempts: number = AuditLogWriteQueue.JOB_ATTEMPTS;
const originalBackoff: number = AuditLogWriteQueue.JOB_BACKOFF_MS;

let workers: Array<Worker> = [];

// Entries as the recorder builds them.
function entries(count: number): Array<AuditLog> {
  return Array.from(
    { length: count },
    (_: unknown, index: number): AuditLog => {
      const entry: AuditLog = new AuditLog();
      entry.projectId = PROJECT;
      entry.resourceType = "Monitor";
      entry.resourceId = ObjectID.generate();
      entry.resourceName = `Website ${index}`;
      entry.action = AuditLogAction.Update;
      entry.changes = [{ field: "name", newValue: `Website ${index}` }];
      entry.retentionDate = new Date(Date.now() + 30 * 24 * 60 * 60 * 1000);
      return entry;
    },
  );
}

function rowsOf(queued: Array<AuditLog>): Array<JSONObject> {
  return queued.map((entry: AuditLog): JSONObject => {
    return AuditLogWriteQueue.toRow(entry);
  });
}

// The rows one insert stored, each with when it was stored taken out.
function storedBy(call: number): Array<JSONObject> {
  return (insertJsonRowsMock.mock.calls[call]![0] as Array<JSONObject>).map(
    (row: JSONObject): JSONObject => {
      expect(row["createdAt"]).toMatch(STORED_AT_TEXT);
      const queuedRow: JSONObject = { ...row };
      delete queuedRow["createdAt"];
      return queuedRow;
    },
  );
}

/*
 * A worker as another server runs one: connections of its own (not the
 * queuing server's), storing each job with AuditLogWriteQueue.run.
 */
function startWorker(): Worker {
  const worker: Worker = new Worker(
    QueueName.AuditLogWrite,
    async (job: Job): Promise<void> => {
      await AuditLogWriteQueue.run(job as never);
    },
    {
      connection: { ...Redis.getRedisOptions(), maxRetriesPerRequest: null },
      concurrency: 5,
    },
  );
  workers.push(worker);
  return worker;
}

async function until(
  condition: () => Promise<boolean> | boolean,
  what: string,
): Promise<void> {
  const deadline: number = Date.now() + 60_000;

  while (!(await condition())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting until ${what}.`);
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

async function counts(): Promise<Record<string, number>> {
  return await Queue.getQueue(QueueName.AuditLogWrite).getJobCounts(
    "waiting",
    "active",
    "delayed",
    "completed",
    "failed",
  );
}

async function isDrained(): Promise<boolean> {
  const now: Record<string, number> = await counts();

  return (
    now["waiting"] === 0 &&
    now["active"] === 0 &&
    now["delayed"] === 0 &&
    now["completed"] === 0
  );
}

describe("audit log entries queued on a real Valkey (#12230)", () => {
  beforeAll(async () => {
    await Redis.connect();
    await Queue.getQueue(QueueName.AuditLogWrite).obliterate({ force: true });
  });

  beforeEach(() => {
    insertJsonRowsMock.mockReset();
    insertJsonRowsMock.mockResolvedValue(undefined);
    AuditLogWriteQueue.queuePassedOverUntil = 0;
  });

  afterEach(async () => {
    await Promise.all(
      workers.map(async (worker: Worker): Promise<void> => {
        await worker.close();
      }),
    );
    workers = [];
    AuditLogWriteQueue.JOB_ATTEMPTS = originalAttempts;
    AuditLogWriteQueue.JOB_BACKOFF_MS = originalBackoff;
    await Queue.getQueue(QueueName.AuditLogWrite).obliterate({ force: true });
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    await Queue.getQueue(QueueName.AuditLogWrite).close();
    await Redis.disconnect();
  });

  test("once queued, the entries are Valkey's: another server's worker stores them as they were queued", async () => {
    const queued: Array<AuditLog> = entries(3);

    await expect(AuditLogWriteQueue.add(queued)).resolves.toEqual([]);

    // Nothing has stored them: they wait in Valkey, in one job.
    expect(insertJsonRowsMock).not.toHaveBeenCalled();
    expect(await counts()).toEqual(
      expect.objectContaining({ waiting: 1, active: 0, completed: 0 }),
    );

    startWorker();

    await until(() => {
      return insertJsonRowsMock.mock.calls.length === 1;
    }, "a worker stored the job");

    expect(storedBy(0)).toEqual(rowsOf(queued));
  });

  test("a stored job is gone from Valkey: its entries are ClickHouse's", async () => {
    const queued: Array<AuditLog> = entries(1);
    await AuditLogWriteQueue.add(queued);

    const job: Job | undefined = await Queue.getQueue(
      QueueName.AuditLogWrite,
    ).getJob(`audit-log-write-${queued[0]!.id!.toString()}`);

    expect(job?.opts.removeOnComplete).toEqual({ count: 0 });
    expect(job?.opts.removeOnFail).toEqual({ count: 10_000 });
    expect(job?.opts.attempts).toBe(AuditLogWriteQueue.JOB_ATTEMPTS);

    startWorker();

    await until(async () => {
      return insertJsonRowsMock.mock.calls.length === 1 && (await isDrained());
    }, "the job was stored");

    expect(await counts()).toEqual(
      expect.objectContaining({
        waiting: 0,
        active: 0,
        delayed: 0,
        completed: 0,
        failed: 0,
      }),
    );
    expect(
      await Queue.getQueue(QueueName.AuditLogWrite).getJob(
        `audit-log-write-${queued[0]!.id!.toString()}`,
      ),
    ).toBeUndefined();
  });

  test("a job ClickHouse refuses is tried again, and stored once it takes it", async () => {
    AuditLogWriteQueue.JOB_BACKOFF_MS = 50;
    insertJsonRowsMock
      .mockRejectedValueOnce(new Error("TOO_MANY_PARTS"))
      .mockRejectedValueOnce(new Error("Timeout error."))
      .mockResolvedValue(undefined);

    const queued: Array<AuditLog> = entries(2);
    await AuditLogWriteQueue.add(queued);

    startWorker();

    await until(async () => {
      return insertJsonRowsMock.mock.calls.length === 3 && (await isDrained());
    }, "the third try stored the job");

    // Each try stored the same entries, by the ids they were queued with.
    for (let call: number = 0; call < 3; call++) {
      expect(storedBy(call)).toEqual(rowsOf(queued));
    }

    expect((await counts())["failed"]).toBe(0);
  });

  test("a bulk change's 200 entries, recorded one by one, are 2 jobs in Valkey and 2 inserts, each entry stored once (#12652)", async () => {
    const queued: Array<AuditLog> = entries(200);

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      for (const entry of queued) {
        await expect(AuditLogWriteQueue.add([entry])).resolves.toEqual([]);
      }
    });

    expect(await counts()).toEqual(
      expect.objectContaining({ waiting: 2, active: 0, completed: 0 }),
    );

    startWorker();

    await until(async () => {
      return insertJsonRowsMock.mock.calls.length === 2 && (await isDrained());
    }, "a worker stored both jobs");

    const stored: Array<JSONObject> = [storedBy(0), storedBy(1)]
      .flat()
      .sort((a: JSONObject, b: JSONObject): number => {
        return String(a["_id"]).localeCompare(String(b["_id"]));
      });
    const expected: Array<JSONObject> = rowsOf(queued).sort(
      (a: JSONObject, b: JSONObject): number => {
        return String(a["_id"]).localeCompare(String(b["_id"]));
      },
    );

    expect(
      insertJsonRowsMock.mock.calls.map((call: Array<unknown>): number => {
        return (call[0] as Array<JSONObject>).length;
      }),
    ).toEqual([100, 100]);
    expect(stored).toEqual(expected);
  });

  test("a job that fails every try is kept with the failed jobs, its entries in it", async () => {
    AuditLogWriteQueue.JOB_ATTEMPTS = 2;
    AuditLogWriteQueue.JOB_BACKOFF_MS = 20;
    insertJsonRowsMock.mockRejectedValue(new Error("Connection refused"));

    const queued: Array<AuditLog> = entries(1);
    await AuditLogWriteQueue.add(queued);

    startWorker();

    await until(async () => {
      return (await counts())["failed"] === 1;
    }, "the job failed its last try");

    expect(insertJsonRowsMock).toHaveBeenCalledTimes(2);

    const failed: Array<Job> = await Queue.getQueue(
      QueueName.AuditLogWrite,
    ).getFailed();

    expect(failed).toHaveLength(1);
    expect(failed[0]!.data["rows"]).toEqual(rowsOf(queued));
  });
});
