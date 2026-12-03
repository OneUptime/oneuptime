import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import DueConnectionReads, {
  DUE_CONNECTION_READS_BATCH_SIZE,
  DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES,
  DUE_CONNECTION_READS_MAX_WORKER_BACKLOG,
  DueConnectionReadKind,
  DueConnectionReadsOptions,
  DueConnectionReadsStop,
  DueConnectionReadsTick,
} from "../../../../Server/Utils/ConnectionReads/DueConnectionReads";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import Telemetry from "../../../../Server/Utils/Telemetry";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";

/*
 * CLAIMING THE CONNECTIONS WHOSE READ IS DUE, AND QUEUEING THEIR READS
 * (#12343), against a table kept in memory that answers the claim and the
 * release as their statements do - due, not deleted, on, and not held by
 * another writer - so what a tick does is seen batch by batch. The
 * statements themselves run on Postgres in DueConnectionReadsPostgres.
 *
 * Until #12343 a tick claimed at most 100 connections and took the ones
 * never read last; now it takes every due connection, those never read
 * first, as long as the Worker queue keeps up.
 */

const NOW: Date = new Date("2026-12-03T10:00:10Z");
const MINUTE: number = 60 * 1000;

interface Row {
  id: string;
  provider: string;
  intervalInMinutes: number;
  nextPullAt: Date | null;
  isEnabled: boolean;
  deletedAt: Date | null;
}

let table: Map<string, Row>;
// Rows another writer holds: a claim skips them.
let held: Set<string>;
let statements: Array<{ sql: string; parameters: Array<unknown> }>;
let findLimits: Array<number>;
let backlog: Array<number | Error>;
let addJobs: jest.SpiedFunction<typeof Queue.addJobs>;
let queuedIds: Array<string>;

function idOf(index: number): string {
  return `00000000-0000-4000-8000-${index.toString(16).padStart(12, "0")}`;
}

function addRows(
  count: number,
  data: Partial<Row> & { from?: number } = {},
): Array<string> {
  const ids: Array<string> = [];
  const from: number = data.from ?? table.size + 1;

  for (let index: number = from; index < from + count; index++) {
    const id: string = idOf(index);

    table.set(id, {
      id,
      provider: data.provider ?? CloudProvider.AWS,
      intervalInMinutes: data.intervalInMinutes ?? 10,
      nextPullAt:
        data.nextPullAt === undefined
          ? new Date(NOW.getTime() - MINUTE)
          : data.nextPullAt,
      isEnabled: data.isEnabled ?? true,
      deletedAt: data.deletedAt ?? null,
    });
    ids.push(id);
  }

  return ids;
}

function isDue(row: Row, now: Date): boolean {
  return (
    row.deletedAt === null &&
    row.isEnabled &&
    (row.nextPullAt === null || row.nextPullAt.getTime() <= now.getTime())
  );
}

function toConnection(row: Row): CloudConnection {
  const connection: CloudConnection = new CloudConnection();
  connection.id = new ObjectID(row.id);
  connection.provider = row.provider as CloudProvider;
  connection.config = { intervalInMinutes: row.intervalInMinutes };

  if (row.nextPullAt) {
    connection.nextPullAt = row.nextPullAt;
  }

  return connection;
}

// Most overdue first, never read before any, then by id: as Postgres orders them.
function dueRows(now: Date): Array<Row> {
  return Array.from(table.values())
    .filter((row: Row): boolean => {
      return isDue(row, now);
    })
    .sort((a: Row, b: Row): number => {
      if (a.nextPullAt === null && b.nextPullAt !== null) {
        return -1;
      }

      if (b.nextPullAt === null && a.nextPullAt !== null) {
        return 1;
      }

      const byTime: number =
        (a.nextPullAt?.getTime() || 0) - (b.nextPullAt?.getTime() || 0);

      return byTime !== 0 ? byTime : a.id.localeCompare(b.id);
    });
}

const query: jest.Mock = jest.fn(
  async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
    statements.push({ sql, parameters });

    if (sql.includes(`"claimed" AS (`)) {
      const [ids, until, now] = parameters as [
        Array<string>,
        Array<string>,
        string,
      ];
      const claimed: Array<{ _id: string }> = [];

      ids.forEach((id: string, index: number): void => {
        const row: Row | undefined = table.get(id);

        if (!row || held.has(id) || !isDue(row, new Date(now))) {
          return;
        }

        row.nextPullAt = new Date(until[index]!);
        claimed.push({ _id: id });
      });

      return claimed;
    }

    if (sql.includes(`"released" AS (`)) {
      const [ids, until, previous] = parameters as [
        Array<string>,
        Array<string>,
        Array<string | null>,
      ];
      const released: Array<{ _id: string }> = [];

      ids.forEach((id: string, index: number): void => {
        const row: Row | undefined = table.get(id);

        if (row && row.nextPullAt?.toISOString() === until[index]) {
          row.nextPullAt = previous[index] ? new Date(previous[index]!) : null;
          released.push({ _id: id });
        }
      });

      return released;
    }

    throw new Error(`An unexpected statement: ${sql}`);
  },
);

const findBy: jest.Mock = jest.fn(
  async (data: { limit: number }): Promise<Array<CloudConnection>> => {
    findLimits.push(data.limit);

    return dueRows(NOW).slice(0, data.limit).map(toConnection);
  },
);

const countBy: jest.Mock = jest.fn(async (): Promise<PositiveNumber> => {
  return new PositiveNumber(dueRows(NOW).length);
});

const service: DatabaseService<CloudConnection> = {
  findBy,
  countBy,
  getRepository: () => {
    return {
      metadata: { tableName: "CloudConnection" },
      manager: { query },
    };
  },
} as unknown as DatabaseService<CloudConnection>;

function jobOf(connectionId: ObjectID, now: Date): QueueBulkJobInput {
  return {
    jobId: `read-${connectionId.toString()}-${Math.floor(now.getTime() / 60000)}`,
    jobName: "Test:Read",
    data: { connectionId: connectionId.toString() },
    options: {
      attempts: 1,
      deduplication: { id: `read-${connectionId.toString()}` },
    },
  };
}

function options(
  overrides: Partial<DueConnectionReadsOptions<CloudConnection>> = {},
): DueConnectionReadsOptions<CloudConnection> {
  return {
    kind: DueConnectionReadKind.Cloud,
    label: "Cloud connections",
    service,
    select: { provider: true, config: true },
    intervalInMinutesOf: (connection: CloudConnection): number => {
      return Number(
        (connection.config as JSONObject | undefined)?.["intervalInMinutes"],
      );
    },
    jobOf,
    now: NOW,
    ...overrides,
  };
}

async function tick(
  overrides: Partial<DueConnectionReadsOptions<CloudConnection>> = {},
): Promise<DueConnectionReadsTick<CloudConnection>> {
  return await DueConnectionReads.claimAndQueue<CloudConnection>(
    options(overrides),
  );
}

function claimStatements(): Array<{ sql: string; parameters: Array<unknown> }> {
  return statements.filter(
    (statement: { sql: string; parameters: Array<unknown> }): boolean => {
      return statement.sql.includes(`"claimed" AS (`);
    },
  );
}

beforeEach(() => {
  table = new Map();
  held = new Set();
  statements = [];
  findLimits = [];
  backlog = [];
  queuedIds = [];
  query.mockClear();
  findBy.mockClear();
  countBy.mockClear();

  addJobs = jest.spyOn(Queue, "addJobs").mockImplementation((async (
    _queue: QueueName,
    jobs: Array<QueueBulkJobInput>,
  ) => {
    for (const job of jobs) {
      queuedIds.push(job.data["connectionId"] as string);
    }

    return [];
  }) as never);

  // Each read of the backlog takes the next value given, then what was queued.
  jest.spyOn(Queue, "getQueueBacklogSize").mockImplementation(async () => {
    const next: number | Error | undefined = backlog.shift();

    if (next instanceof Error) {
      throw next;
    }

    return next ?? 0;
  });

  jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("DueConnectionReads.claimAndQueue", () => {
  test("claims and queues every due connection in one tick - well past the 100 a minute it used to stop at", async () => {
    const ids: Array<string> = addRows(1234);

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.claimed).toBe(1234);
    expect(result.queued).toBe(1234);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Done);
    expect(new Set(queuedIds)).toEqual(new Set(ids));
    expect(queuedIds).toHaveLength(1234);

    // A batch to a read, a claim statement and a queue round trip.
    expect(findLimits).toEqual([500, 500, 500]);
    expect(claimStatements()).toHaveLength(3);
    expect(addJobs).toHaveBeenCalledTimes(3);
    expect(
      addJobs.mock.calls.map((call: Array<unknown>): number => {
        return (call[1] as Array<unknown>).length;
      }),
    ).toEqual([500, 500, 234]);

    // Nothing is due any more: each one's next read moved on.
    expect(dueRows(NOW)).toEqual([]);
  });

  test("reads the due connections with what their interval needs, most overdue first and those never read before any", async () => {
    addRows(3);

    await tick();

    const request: {
      query: JSONObject;
      select: JSONObject;
      sort: JSONObject;
      skip: number;
      limit: number;
      props: JSONObject;
    } = findBy.mock.calls[0]![0] as never;

    expect(request.query["isEnabled"]).toBe(true);
    const operator: { _getSql: (alias: string) => string } = request.query[
      "nextPullAt"
    ] as never;
    expect(operator._getSql("nextPullAt")).toContain("IS NULL");
    expect(operator._getSql("nextPullAt")).toContain("<=");

    // NULLS FIRST: Postgres puts NULL last in an ascending order.
    expect(request.sort).toEqual({
      nextPullAt: { direction: "ASC", nulls: "FIRST" },
      _id: "ASC",
    });
    expect(request.skip).toBe(0);
    expect(request.limit).toBe(DUE_CONNECTION_READS_BATCH_SIZE);
    expect(request.props).toEqual({ isRoot: true });
    // Its id and next read besides what the caller asked for.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "config",
      "nextPullAt",
      "provider",
    ]);
  });

  test("with a backlog of overdue connections, one never read is claimed on the next tick", async () => {
    // 2,000 overdue, and the workers' room for one batch only.
    addRows(2000, { nextPullAt: new Date(NOW.getTime() - 60 * MINUTE) });
    const [fresh] = addRows(1, { nextPullAt: null });
    backlog = [DUE_CONNECTION_READS_MAX_WORKER_BACKLOG - 500, 1000];

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.claimed).toBe(500);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Backlog);
    expect(queuedIds[0]).toBe(fresh);
  });

  test("claims each connection one of its own intervals ahead", async () => {
    const [aws] = addRows(1, { intervalInMinutes: 10 });
    const [azure] = addRows(1, { intervalInMinutes: 30 });
    const [broken] = addRows(1, { intervalInMinutes: Number.NaN });
    const [zero] = addRows(1, { intervalInMinutes: 0 });

    await tick();

    const [ids, until, now] = claimStatements()[0]!.parameters as [
      Array<string>,
      Array<string>,
      string,
    ];
    const claimedUntil: Map<string, string> = new Map(
      ids.map((id: string, index: number): [string, string] => {
        return [id, until[index]!];
      }),
    );

    expect(now).toBe(NOW.toISOString());
    expect(claimedUntil.get(aws!)).toBe(
      new Date(NOW.getTime() + 10 * MINUTE).toISOString(),
    );
    expect(claimedUntil.get(azure!)).toBe(
      new Date(NOW.getTime() + 30 * MINUTE).toISOString(),
    );
    // An interval that reads as no number waits the fallback...
    expect(claimedUntil.get(broken!)).toBe(
      new Date(
        NOW.getTime() +
          DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES * MINUTE,
      ).toISOString(),
    );
    // ... and none waits under a minute, or the same tick would claim it again.
    expect(claimedUntil.get(zero!)).toBe(
      new Date(NOW.getTime() + MINUTE).toISOString(),
    );
  });

  test("claims before it queues, and queues each claimed connection's own job", async () => {
    const [id] = addRows(1);

    await tick();

    expect(query.mock.invocationCallOrder[0]!).toBeLessThan(
      addJobs.mock.invocationCallOrder[0]!,
    );
    expect(addJobs.mock.calls[0]).toEqual([
      QueueName.Worker,
      [jobOf(new ObjectID(id!), NOW)],
    ]);
  });

  test("a connection another writer holds is left to it: not queued, not this tick's", async () => {
    const ids: Array<string> = addRows(5);
    held.add(ids[1]!);
    held.add(ids[3]!);

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.claimed).toBe(3);
    expect(queuedIds.sort()).toEqual([ids[0], ids[2], ids[4]]);
    expect(
      result.due.map((connection: CloudConnection): string => {
        return connection.id!.toString();
      }),
    ).toEqual([ids[0], ids[2], ids[4]]);
  });

  test("a batch another claim took whole stops the tick rather than reading it again", async () => {
    const ids: Array<string> = addRows(DUE_CONNECTION_READS_BATCH_SIZE + 10);

    for (const id of ids) {
      held.add(id);
    }

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Contended);
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();
    expect(result.due).toEqual([]);
  });

  test("tops the Worker queue up to its bound and stops there, saying how many wait", async () => {
    addRows(300);
    // 900 waiting: room for 100. Then the 100 queued fill it.
    backlog = [900, 1000];

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(findLimits).toEqual([100]);
    expect(result.claimed).toBe(100);
    expect(result.queued).toBe(100);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Backlog);
    expect(countBy).toHaveBeenCalledTimes(1);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "Cloud connections: 200 due for a read wait for the next minute: the Worker queue has 1000 or more jobs waiting",
      ),
    );
  });

  test("claims nothing while the Worker queue is behind", async () => {
    addRows(10);
    backlog = [DUE_CONNECTION_READS_MAX_WORKER_BACKLOG + 5];

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(findBy).not.toHaveBeenCalled();
    expect(result.claimed).toBe(0);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Backlog);
    expect(dueRows(NOW)).toHaveLength(10);
  });

  test("a backlog that cannot be read claims one batch this minute, then stops", async () => {
    addRows(1200);
    backlog = [new Error("redis is not answering")];

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(findLimits).toEqual([DUE_CONNECTION_READS_BATCH_SIZE]);
    expect(result.claimed).toBe(DUE_CONNECTION_READS_BATCH_SIZE);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Backlog);
  });

  test("a backlog that reads as no number claims one batch, then stops", async () => {
    addRows(700);
    (Queue.getQueueBacklogSize as jest.Mock).mockResolvedValue(
      Number.NaN as never,
    );

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(findLimits).toEqual([DUE_CONNECTION_READS_BATCH_SIZE]);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Backlog);
  });

  test("stops at its deadline: what it claimed is queued, the rest waits for the next minute", async () => {
    addRows(1200);
    const deadline: JobDeadline = new JobDeadline();

    addJobs.mockImplementation((async (
      _queue: QueueName,
      jobs: Array<QueueBulkJobInput>,
    ) => {
      queuedIds.push(
        ...jobs.map((job: QueueBulkJobInput): string => {
          return job.data["connectionId"] as string;
        }),
      );
      deadline.end();
      return [];
    }) as never);

    const result: DueConnectionReadsTick<CloudConnection> = await tick({
      deadline,
    });

    expect(result.queued).toBe(500);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Deadline);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "Cloud connections: 700 due for a read wait for the next minute: this minute's claims ran out of time",
      ),
    );
  });

  test("a deadline passed already claims nothing", async () => {
    addRows(5);
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    const result: DueConnectionReadsTick<CloudConnection> = await tick({
      deadline,
    });

    expect(findBy).not.toHaveBeenCalled();
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Deadline);
  });

  test("a claim the database refuses queues nothing; the batch is still due and this tick's", async () => {
    addRows(3);
    query.mockRejectedValueOnce(new Error("Postgres is not answering"));

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.claimed).toBe(0);
    expect(result.queued).toBe(0);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Error);
    expect(result.due).toHaveLength(3);
    expect(result.error).toBeUndefined();
    expect(addJobs).not.toHaveBeenCalled();
    expect(dueRows(NOW)).toHaveLength(3);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "Cloud connections: 3 due for a read could not be claimed",
      ),
    );
  });

  test("reads that cannot be queued are handed back, to be claimed again next minute", async () => {
    const overdue: Date = new Date(NOW.getTime() - 7 * MINUTE);
    const [onSchedule] = addRows(1, { nextPullAt: overdue });
    const [fresh] = addRows(1, { nextPullAt: null });
    addJobs.mockRejectedValueOnce(new Error("redis unavailable"));

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.claimed).toBe(2);
    expect(result.queued).toBe(0);
    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Error);

    // Each is back where it was: due, in its old place.
    expect(table.get(onSchedule!)!.nextPullAt).toEqual(overdue);
    expect(table.get(fresh!)!.nextPullAt).toBeNull();

    const release: { parameters: Array<unknown> } = statements.find(
      (statement: { sql: string }): boolean => {
        return statement.sql.includes(`"released" AS (`);
      },
    )!;
    expect(release.parameters[0]).toEqual([fresh, onSchedule]);
    expect(release.parameters[2]).toEqual([null, overdue.toISOString()]);
  });

  test("a failed read of the due connections is handed to the caller, never thrown past what was done", async () => {
    addRows(2);
    findBy.mockRejectedValueOnce(new Error("Postgres is restarting"));

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result.stoppedBecause).toBe(DueConnectionReadsStop.Error);
    expect((result.error as Error).message).toBe("Postgres is restarting");
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("nothing due is nothing claimed and nothing queued", async () => {
    addRows(4, { nextPullAt: new Date(NOW.getTime() + MINUTE) });
    addRows(2, { isEnabled: false });
    addRows(2, { deletedAt: NOW });

    const result: DueConnectionReadsTick<CloudConnection> = await tick();

    expect(result).toEqual({
      due: [],
      claimed: 0,
      queued: 0,
      stoppedBecause: DueConnectionReadsStop.Done,
    });
    expect(query).not.toHaveBeenCalled();
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("records what each tick left due, by kind: 0 when it claimed them all", async () => {
    const record: jest.Mock = jest.fn();
    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest
      .spyOn(AppMetrics, "getConnectionReadsLeftDue")
      .mockReturnValue({ record } as never);

    addRows(3);
    await tick({ kind: DueConnectionReadKind.NetworkController });

    expect(record).toHaveBeenCalledWith(0, {
      "connection.kind": "network_controller",
      reason: "done",
    });

    addRows(20, { from: 100 });
    backlog = [DUE_CONNECTION_READS_MAX_WORKER_BACKLOG];
    await tick({ kind: DueConnectionReadKind.Llm });

    expect(record).toHaveBeenLastCalledWith(20, {
      "connection.kind": "llm",
      reason: "backlog",
    });
  });

  test("a tick that failed records nothing on the metric", async () => {
    const record: jest.Mock = jest.fn();
    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest
      .spyOn(AppMetrics, "getConnectionReadsLeftDue")
      .mockReturnValue({ record } as never);

    addRows(2);
    query.mockRejectedValueOnce(new Error("Postgres is not answering"));
    await tick();

    expect(record).not.toHaveBeenCalled();
  });
});

describe("the claim and release statements", () => {
  test("the claim takes only rows still due, skips the ones another writer holds, and says which it wrote", () => {
    const sql: string = DueConnectionReads.getClaimStatement("CloudConnection");

    expect(sql).toContain(`FROM "CloudConnection" AS c`);
    expect(sql).toContain(`c."deletedAt" IS NULL`);
    expect(sql).toContain(`c."isEnabled" = true`);
    expect(sql).toContain(
      `(c."nextPullAt" IS NULL OR c."nextPullAt" <= $3::timestamptz)`,
    );
    // Not FOR UPDATE: a read's writes that name the connection do not wait.
    expect(sql).toContain("FOR NO KEY UPDATE OF c SKIP LOCKED");
    expect(sql).toContain(
      `unnest($1::uuid[], $2::timestamptz[]) AS "planned"("id", "claimedUntil")`,
    );
    // A SELECT of the CTE's rows: TypeORM answers a bare UPDATE with [rows, count].
    expect(sql.trim().endsWith(`SELECT "_id" FROM "claimed"`)).toBe(true);
  });

  test("the release gives back only the claims nothing moved on since", () => {
    const sql: string = DueConnectionReads.getReleaseStatement(
      "DeviceManagementConnection",
    );

    expect(sql).toContain(`UPDATE "DeviceManagementConnection" AS c`);
    expect(sql).toContain(`c."nextPullAt" = "claim"."claimedUntil"`);
    expect(sql).toContain(`SET "nextPullAt" = "claim"."previous"`);
    expect(sql.trim().endsWith(`SELECT "_id" FROM "released"`)).toBe(true);
  });

  test("a table name that is not one is refused", () => {
    expect(() => {
      return DueConnectionReads.getClaimStatement(`Cloud"; DROP TABLE x; --`);
    }).toThrow("Not a table name");
  });

  test("the next read a claim gives is one interval on, never under a minute", () => {
    expect(
      DueConnectionReads.claimedUntil({ now: NOW, intervalInMinutes: 5 }),
    ).toEqual(new Date(NOW.getTime() + 5 * MINUTE));
    expect(
      DueConnectionReads.claimedUntil({ now: NOW, intervalInMinutes: 0.25 }),
    ).toEqual(new Date(NOW.getTime() + MINUTE));
    expect(
      DueConnectionReads.claimedUntil({
        now: NOW,
        intervalInMinutes: Number.POSITIVE_INFINITY,
      }),
    ).toEqual(
      new Date(
        NOW.getTime() +
          DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES * MINUTE,
      ),
    );
  });
});
