import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis from "../../../../Server/Infrastructure/Redis";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import WorkerQueues from "../../../../Server/Infrastructure/WorkerQueues";
import MonitorProbeService from "../../../../Server/Services/MonitorProbeService";
import ProbeService from "../../../../Server/Services/ProbeService";
import * as ClickhouseCapacity from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseCapacity";
import * as PgBouncerPools from "../../../../Server/Utils/InstanceHealth/PgBouncerPools";
import logger from "../../../../Server/Utils/Logger";
import {
  getWaitingSinceMs,
  readClickhouseDisks,
  readClickhouseDiskSettings,
  readGlobalProbeBacklog,
  readInstanceCapacityFacts,
  readOldestWaitingMs,
  readPgBouncer,
  readPostgresConnections,
  readPostgresDisk,
  readQueueWaits,
  readTelemetryWriterShedding,
  readValkeyMemory,
  WaitingJobsQueue,
  withReadTimeout,
} from "../../../../Server/Utils/InstanceHealth/InstanceCapacity";
import {
  POSTGRES_CONNECTION_COUNTS_SQL,
  POSTGRES_DATABASES_SIZE_SQL,
  POSTGRES_WAL_SIZE_SQL,
} from "../../../../Server/Utils/InstanceHealth/PostgresReadings";
import { PostgresVolumeSource } from "../../../../Types/InstallationHealth/PostgresDisk";
import { InstanceCapacityPgBouncerReading } from "../../../../Types/InstanceCapacity/PgBouncerPools";
import {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityFacts,
  InstanceCapacityQueueReading,
  InstanceCapacityValkey,
  InstanceCapacityValkeyReading,
  PROBE_MONITOR_LATE_AFTER_MS,
} from "../../../../Types/InstanceCapacity/InstanceCapacity";
import ObjectID from "../../../../Types/ObjectID";
import { getServerInstallKind } from "../../../../Server/Utils/ServerSetup/ServerInstallKind";
import { readQueueJobsRunBy } from "../../../../Types/InstanceCapacity/QueueWait";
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
 * What the capacity checks read (Server/Utils/InstanceHealth/
 * InstanceCapacity): each reading cheap and bounded, and each one failing
 * open - a datastore that does not answer is "could not be read", never an
 * empty answer and never a thrown error.
 */

const NOW: number = Date.parse("2026-12-03T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

type Hash = Record<string, string | null>;

// HMGET as the fake Valkey answers it: a hash's fields, null where one is not.
type HashFieldsRead = (
  key: unknown,
  ...fields: Array<unknown>
) => Promise<Array<string | null>>;

// A queue of BullMQ's shape: the ids at the ends of its sets, and job hashes.
const fakeQueue: (data: {
  ids: Array<Array<string>>;
  hashes: Record<string, Hash>;
}) => WaitingJobsQueue & {
  getRanges: Mock<WaitingJobsQueue["getRanges"]>;
  hmget: Mock<HashFieldsRead>;
} = (data: {
  ids: Array<Array<string>>;
  hashes: Record<string, Hash>;
}): WaitingJobsQueue & {
  getRanges: Mock<WaitingJobsQueue["getRanges"]>;
  hmget: Mock<HashFieldsRead>;
} => {
  let read: number = 0;
  const hmget: Mock<HashFieldsRead> = jest.fn<HashFieldsRead>(
    async (
      key: unknown,
      ...fields: Array<unknown>
    ): Promise<Array<string | null>> => {
      const hash: Hash = data.hashes[String(key)] || {};

      return fields.map((field: unknown): string | null => {
        return hash[String(field)] ?? null;
      });
    },
  );

  return {
    getRanges: jest.fn<WaitingJobsQueue["getRanges"]>(
      async (): Promise<Array<string>> => {
        const ids: Array<string> =
          data.ids[Math.min(read, data.ids.length - 1)] || [];
        read++;
        return ids;
      },
    ),
    toKey: (type: string): string => {
      return `bull:Test:${type}`;
    },
    client: Promise.resolve({ hmget: hmget as never }),
    hmget,
  };
};

beforeEach(() => {
  // A read that fails says so in the log; the tests read what it returned.
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("when a waiting job could first have run", () => {
  test("from when it was added", () => {
    expect(
      getWaitingSinceMs({
        timestamp: String(NOW - 5 * MINUTE),
        opts: "{}",
        processedOn: null,
      }),
    ).toBe(NOW - 5 * MINUTE);
  });

  test("a delayed job - a cron's next run - from when its delay ran out, read from its options", () => {
    // BullMQ zeroes the hash's own delay once it moves the job to wait.
    expect(
      getWaitingSinceMs({
        timestamp: String(NOW - 60 * MINUTE),
        opts: JSON.stringify({ delay: 55 * MINUTE, attempts: 1 }),
        processedOn: null,
      }),
    ).toBe(NOW - 5 * MINUTE);
  });

  test("a job back after a failed or stalled attempt, from that attempt at the earliest", () => {
    expect(
      getWaitingSinceMs({
        timestamp: String(NOW - 30 * MINUTE),
        opts: "{}",
        processedOn: String(NOW - MINUTE),
      }),
    ).toBe(NOW - MINUTE);
  });

  /*
   * #13072: a job promoted before its delay ran out - a new record's
   * follow-up job, handed over once its first steps are done - or after a
   * delay that was put back, says when in its data, and waits from then.
   */
  test("a job made ready early, or late, waits from when its data says it was made ready", () => {
    const added: number = NOW - 3 * MINUTE;
    const lease: string = JSON.stringify({ delay: 45_000 });

    // Handed over 2 seconds after it was added: its lease had not run out.
    expect(
      getWaitingSinceMs({
        timestamp: String(added),
        opts: lease,
        processedOn: null,
        data: JSON.stringify({ readyAt: added + 2_000 }),
      }),
    ).toBe(added + 2_000);
    // Handed over after first steps that ran 2 minutes, the lease put back.
    expect(
      getWaitingSinceMs({
        timestamp: String(added),
        opts: lease,
        processedOn: null,
        data: JSON.stringify({ readyAt: added + 2 * MINUTE }),
      }),
    ).toBe(added + 2 * MINUTE);
    // Back after a failed attempt: from that attempt at the earliest.
    expect(
      getWaitingSinceMs({
        timestamp: String(added),
        opts: lease,
        processedOn: String(NOW - 10_000),
        data: JSON.stringify({ readyAt: added + 2_000 }),
      }),
    ).toBe(NOW - 10_000);
    // Data that says nothing of it: from its delay, as before.
    for (const data of [
      null,
      "{not json",
      JSON.stringify({ readyAt: "soon" }),
      JSON.stringify([1, 2]),
    ]) {
      expect(
        getWaitingSinceMs({
          timestamp: String(added),
          opts: lease,
          processedOn: null,
          data: data,
        }),
      ).toBe(added + 45_000);
    }
  });

  test("a hash that is gone, or garbled options, is read as well as it can be", () => {
    expect(
      getWaitingSinceMs({ timestamp: null, opts: null, processedOn: null }),
    ).toBeNull();
    expect(
      getWaitingSinceMs({ timestamp: "soon", opts: null, processedOn: null }),
    ).toBeNull();
    expect(
      getWaitingSinceMs({
        timestamp: String(NOW - MINUTE),
        opts: "{not json",
        processedOn: "never",
      }),
    ).toBe(NOW - MINUTE);
    expect(
      getWaitingSinceMs({
        timestamp: String(NOW - MINUTE),
        opts: JSON.stringify({ delay: -500 }),
        processedOn: null,
      }),
    ).toBe(NOW - MINUTE);
  });
});

describe("how long a queue's oldest job has waited", () => {
  test("nothing waiting is 0", async () => {
    const queue: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [[]],
      hashes: {},
    });

    expect(await readOldestWaitingMs(queue, NOW)).toBe(0);
    expect(queue.hmget).not.toHaveBeenCalled();
  });

  test("reads the wait list's tail and the prioritized set's head, and only three fields of each job", async () => {
    const queue: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["tail", "prioritized-head"]],
      hashes: {
        "bull:Test:tail": { timestamp: String(NOW - 3 * MINUTE), opts: "{}" },
        "bull:Test:prioritized-head": {
          timestamp: String(NOW - 12 * MINUTE),
          opts: "{}",
        },
      },
    });

    expect(await readOldestWaitingMs(queue, NOW)).toBe(12 * MINUTE);
    expect(queue.getRanges).toHaveBeenCalledWith(
      ["waiting", "prioritized"],
      0,
      0,
      true,
    );

    for (const call of queue.hmget.mock.calls) {
      // Never the job's data: a telemetry job's is its whole batch.
      expect(call.slice(1)).toEqual(["timestamp", "opts", "processedOn"]);
    }
  });

  test("a job that left between the two reads is read again; twice, and the queue could not be read", async () => {
    const recovered: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["gone"], ["next"]],
      hashes: {
        "bull:Test:next": { timestamp: String(NOW - 4 * MINUTE), opts: "{}" },
      },
    });

    expect(await readOldestWaitingMs(recovered, NOW)).toBe(4 * MINUTE);

    const busy: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["gone"], ["gone-too"]],
      hashes: {},
    });

    expect(await readOldestWaitingMs(busy, NOW)).toBeNull();
  });

  test("a job from the future waited no time at all", async () => {
    const queue: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["early"]],
      hashes: {
        "bull:Test:early": { timestamp: String(NOW + MINUTE), opts: "{}" },
      },
    });

    expect(await readOldestWaitingMs(queue, NOW)).toBe(0);
  });
});

describe("a read that does not answer", () => {
  test("is given up on after its timeout", async () => {
    await expect(
      withReadTimeout(
        "Valkey",
        (): Promise<never> => {
          return new Promise<never>(() => {
            // Never answers.
          });
        },
        20,
      ),
    ).rejects.toThrow("Valkey did not answer within 20\u00A0ms.");
  });

  test("answers as it answered, and its error as it failed", async () => {
    await expect(
      withReadTimeout("Valkey", async (): Promise<number> => {
        return 42;
      }),
    ).resolves.toBe(42);
    await expect(
      withReadTimeout("Valkey", async (): Promise<number> => {
        throw new Error("refused");
      }),
    ).rejects.toThrow("refused");
  });
});

describe("the queues", () => {
  const useQueues: (
    queues: Partial<Record<string, WaitingJobsQueue | Error>>,
  ) => SpyInstance<typeof Queue.getQueue> = (
    queues: Partial<Record<string, WaitingJobsQueue | Error>>,
  ): SpyInstance<typeof Queue.getQueue> => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    return jest
      .spyOn(Queue, "getQueue")
      .mockImplementation((name: QueueName): never => {
        const queue: WaitingJobsQueue | Error | undefined = queues[name];

        if (queue instanceof Error) {
          throw queue;
        }

        return (queue ||
          fakeQueue({ ids: [[]], hashes: {} })) as unknown as never;
      });
  };

  test("are the workers' queues, each a QueueName", () => {
    for (const name of INSTANCE_CAPACITY_QUEUES) {
      expect(Object.values(QueueName)).toContain(name);
    }
  });

  test("each queue's oldest job, and a queue that fails is the only one not read", async () => {
    const getQueue: SpyInstance<typeof Queue.getQueue> = useQueues({
      [QueueName.Telemetry]: fakeQueue({
        ids: [["t"]],
        hashes: {
          "bull:Test:t": { timestamp: String(NOW - 11 * MINUTE), opts: "{}" },
        },
      }),
      [QueueName.Worker]: new Error("connection reset"),
    });

    const readings: Array<InstanceCapacityQueueReading> =
      await readQueueWaits(NOW);

    expect(readings).toEqual([
      { queue: "Telemetry", oldestWaitingMs: 11 * MINUTE },
      { queue: "MonitorIngest", oldestWaitingMs: 0 },
      { queue: "Worker", oldestWaitingMs: null },
      { queue: "WorkerCritical", oldestWaitingMs: 0 },
      { queue: "WorkerNotifications", oldestWaitingMs: 0 },
      { queue: "TelemetryMonitorEvaluation", oldestWaitingMs: 0 },
      { queue: "RecordCreatedFollowUp", oldestWaitingMs: 0 },
    ]);
    expect(getQueue).toHaveBeenCalledTimes(INSTANCE_CAPACITY_QUEUES.length);
  });

  /*
   * #13072: a new record's follow-up job is added with its lease as its
   * delay, which its first steps put back, and promoted once they are done.
   * It says when in its data, which is read for that queue alone: never a
   * telemetry job's, which is its whole batch.
   */
  test("a new record's follow-up job waits from when it was handed over, read from its data; no other queue's data is read", async () => {
    const followUp: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["handed-over"]],
      hashes: {
        "bull:Test:handed-over": {
          // Added 3 minutes ago with its 45-second lease, handed over a minute ago.
          timestamp: String(NOW - 3 * MINUTE),
          opts: JSON.stringify({ delay: 45_000, priority: 1 }),
          data: JSON.stringify({ stage: "Rest", readyAt: NOW - MINUTE }),
        },
      },
    });
    const telemetry: ReturnType<typeof fakeQueue> = fakeQueue({
      ids: [["t"]],
      hashes: {
        "bull:Test:t": {
          timestamp: String(NOW - 2 * MINUTE),
          opts: "{}",
          data: JSON.stringify({ readyAt: NOW }),
        },
      },
    });

    useQueues({
      [QueueName.RecordCreatedFollowUp]: followUp,
      [QueueName.Telemetry]: telemetry,
    });

    const readings: Array<InstanceCapacityQueueReading> =
      await readQueueWaits(NOW);

    expect(readings).toContainEqual({
      queue: "RecordCreatedFollowUp",
      oldestWaitingMs: MINUTE,
    });
    expect(readings).toContainEqual({
      queue: "Telemetry",
      oldestWaitingMs: 2 * MINUTE,
    });
    expect(followUp.hmget.mock.calls[0]!.slice(1)).toEqual([
      "timestamp",
      "opts",
      "processedOn",
      "data",
    ]);
    expect(telemetry.hmget.mock.calls[0]!.slice(1)).toEqual([
      "timestamp",
      "opts",
      "processedOn",
    ]);
  });

  // OneUptime Health's doctor reads every queue, not only Capacity's (#12931).
  test("are read for the queues named", async () => {
    const getQueue: SpyInstance<typeof Queue.getQueue> = useQueues({
      [QueueName.Runbook]: fakeQueue({
        ids: [["r"]],
        hashes: {
          "bull:Test:r": { timestamp: String(NOW - 15 * MINUTE), opts: "{}" },
        },
      }),
    });

    expect(
      await readQueueWaits(NOW, [QueueName.Runbook, QueueName.Workflow]),
    ).toEqual([
      { queue: "Runbook", oldestWaitingMs: 15 * MINUTE },
      { queue: "Workflow", oldestWaitingMs: 0 },
    ]);
    expect(getQueue).toHaveBeenCalledTimes(2);
  });

  test("are not read at all while the queues' Valkey is away, so no read waits on its reconnect", async () => {
    const getQueue: SpyInstance<typeof Queue.getQueue> = useQueues({});

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(
      (await readQueueWaits(NOW)).map(
        (reading: InstanceCapacityQueueReading) => {
          return reading.oldestWaitingMs;
        },
      ),
    ).toEqual(
      INSTANCE_CAPACITY_QUEUES.map((): null => {
        return null;
      }),
    );
    expect(getQueue).not.toHaveBeenCalled();
  });

  test("a separate queue Valkey must itself be ready", async () => {
    const getQueue: SpyInstance<typeof Queue.getQueue> = useQueues({});

    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest
      .spyOn(Redis, "getBullMqClient")
      .mockReturnValue({ status: "reconnecting" } as never);

    expect(
      (await readQueueWaits(NOW)).every(
        (reading: InstanceCapacityQueueReading) => {
          return reading.oldestWaitingMs === null;
        },
      ),
    ).toBe(true);
    expect(getQueue).not.toHaveBeenCalled();
  });
});

const INFO: (used: number, max: number) => string = (
  used: number,
  max: number,
): string => {
  return [
    "# Memory",
    `used_memory:${used}`,
    `maxmemory:${max}`,
    "maxmemory_policy:noeviction",
  ].join("\r\n");
};

describe("Valkey's memory", () => {
  test("of its own Valkey", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      info: jest.fn(async () => {
        return INFO(700, 1000);
      }),
      call: jest.fn(async () => {
        return ["maxclients", "10000"];
      }),
    } as never);

    expect(await readValkeyMemory()).toEqual([
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: 700,
        maxBytes: 1000,
      },
    ]);
  });

  test("and of the queues' Valkey when it is apart; one that does not answer is read as such", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      info: jest.fn(async () => {
        throw new Error("LOADING");
      }),
      call: jest.fn(),
    } as never);
    jest.spyOn(Redis, "getBullMqClient").mockReturnValue({
      status: "ready",
      info: jest.fn(async () => {
        return INFO(5, 0);
      }),
      call: jest.fn(async () => {
        return ["maxclients", "10000"];
      }),
    } as never);

    const readings: Array<InstanceCapacityValkeyReading> =
      await readValkeyMemory();

    expect(readings).toEqual([
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: null,
        maxBytes: null,
      },
      // No maxmemory: 0, which the check reads as a Valkey with no limit.
      {
        instance: InstanceCapacityValkey.QueueValkey,
        usedBytes: 5,
        maxBytes: 0,
      },
    ]);
  });

  test("a Valkey that is not connected is not asked", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);

    expect(await readValkeyMemory()).toEqual([
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: null,
        maxBytes: null,
      },
    ]);
  });
});

describe("PostgreSQL's connections", () => {
  // The data source's query: one statement, answered with its rows.
  type Query = (sql: string) => Promise<unknown>;

  const useDataSource: (query: Mock<Query> | null) => void = (
    query: Mock<Query> | null,
  ): void => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(
        (query ? { isInitialized: true, query } : null) as never,
      );
  };

  /*
   * As the doctor, the alerts and the Enterprise check count them (#12770):
   * every role's backends, masked ones included, against max_connections
   * less the slots reserved for superusers.
   */
  test("every role's backends against what OneUptime's role can open", async () => {
    const query: Mock<Query> = jest.fn<Query>(async () => {
      return [
        { max_connections: "100", reserved_connections: "3", backends: "61" },
      ];
    });

    useDataSource(query);

    expect(await readPostgresConnections()).toEqual({ inUse: 61, max: 97 });
    expect(String(query.mock.calls[0]![0])).toBe(
      POSTGRES_CONNECTION_COUNTS_SQL,
    );
  });

  test("no database, a failed query or an answer that is not one is null", async () => {
    useDataSource(null);
    expect(await readPostgresConnections()).toBeNull();

    useDataSource(
      jest.fn<Query>(async () => {
        throw new Error("too many clients already");
      }),
    );
    expect(await readPostgresConnections()).toBeNull();

    useDataSource(
      jest.fn<Query>(async () => {
        return [{ max_connections: null, backends: "x" }];
      }),
    );
    expect(await readPostgresConnections()).toBeNull();
  });
});

describe("PostgreSQL's disk (#12766)", () => {
  type Query = (sql: string) => Promise<unknown>;

  const GI: number = 1024 * 1024 * 1024;
  // The chart's own PostgreSQL, its volume 25Gi.
  const CHART_ENV: Record<string, string> = {
    POSTGRES_VOLUME_SIZE_BYTES: String(25 * GI),
    POSTGRES_VOLUME_SIZE_SETTING: "postgresql.primary.persistence.size",
  };

  // Answers the databases' size, and the WAL's or the error it fails with.
  const useDataSource: (data: {
    databasesBytes: string;
    wal: string | Error;
  }) => Mock<Query> = (data: {
    databasesBytes: string;
    wal: string | Error;
  }): Mock<Query> => {
    const query: Mock<Query> = jest.fn<Query>(async (sql: string) => {
      if (sql === POSTGRES_WAL_SIZE_SQL) {
        if (data.wal instanceof Error) {
          throw data.wal;
        }

        return [{ bytes: data.wal }];
      }

      return [{ bytes: data.databasesBytes }];
    });

    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ isInitialized: true, query } as never);

    return query;
  };

  test("what its databases and WAL take of the volume the chart sized", async () => {
    const query: Mock<Query> = useDataSource({
      databasesBytes: String(20 * GI),
      wal: String(GI),
    });

    expect(await readPostgresDisk(CHART_ENV)).toEqual({
      totalBytes: 25 * GI,
      usedBytes: 21 * GI,
      source: PostgresVolumeSource.Chart,
    });
    expect(
      query.mock.calls.map((call: Array<unknown>) => {
        return call[0];
      }),
    ).toEqual([POSTGRES_DATABASES_SIZE_SQL, POSTGRES_WAL_SIZE_SQL]);
  });

  test("WAL a role may not read counts as none", async () => {
    useDataSource({
      databasesBytes: String(20 * GI),
      wal: new Error("permission denied for function pg_ls_waldir"),
    });

    expect(await readPostgresDisk(CHART_ENV)).toEqual({
      totalBytes: 25 * GI,
      usedBytes: 20 * GI,
      source: PostgresVolumeSource.Chart,
    });
  });

  test("a size the install does not tell is nothing to measure, and PostgreSQL is not asked", async () => {
    const query: Mock<Query> = useDataSource({
      databasesBytes: "1",
      wal: "1",
    });

    expect(await readPostgresDisk({})).toEqual({
      totalBytes: null,
      usedBytes: null,
    });
    expect(query).not.toHaveBeenCalled();
  });

  test("no database, or databases that cannot be read, is null", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(null as never);
    expect(await readPostgresDisk(CHART_ENV)).toBeNull();

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      isInitialized: true,
      query: jest.fn<Query>(async () => {
        throw new Error("could not write to file: No space left on device");
      }),
    } as never);
    expect(await readPostgresDisk(CHART_ENV)).toBeNull();
  });
});

describe("PgBouncer's pools (#12913)", () => {
  const READING: InstanceCapacityPgBouncerReading = {
    clientsWaiting: [2, 3],
    maxWaitMs: 1500,
    serverConnections: 180,
    poolSize: 180,
  };

  test("are read where OneUptime reaches PostgreSQL through PgBouncer", async () => {
    const read: SpyInstance<typeof PgBouncerPools.readPgBouncerPoolsReading> =
      jest
        .spyOn(PgBouncerPools, "readPgBouncerPoolsReading")
        .mockResolvedValue(READING);

    expect(await readPgBouncer({ DATABASE_POOLER: "pgbouncer" })).toEqual(
      READING,
    );
    expect(await readPgBouncer({ DATABASE_HOST: "pgbouncer" })).toEqual(
      READING,
    );
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("are not asked where it reaches PostgreSQL directly", async () => {
    const read: SpyInstance<typeof PgBouncerPools.readPgBouncerPoolsReading> =
      jest.spyOn(PgBouncerPools, "readPgBouncerPoolsReading");

    expect(await readPgBouncer({ DATABASE_HOST: "postgres" })).toBeUndefined();
    expect(read).not.toHaveBeenCalled();
  });

  test("a PgBouncer that fails is null, never healthy", async () => {
    jest
      .spyOn(PgBouncerPools, "readPgBouncerPoolsReading")
      .mockRejectedValue(new Error("connect ECONNREFUSED 10.0.0.7:6432"));

    expect(await readPgBouncer({ DATABASE_POOLER: "pgbouncer" })).toBeNull();
  });
});

describe("the global probes", () => {
  const probe: (
    id: string,
    name: string,
    status: ProbeConnectionStatus,
  ) => Probe = (
    id: string,
    name: string,
    status: ProbeConnectionStatus,
  ): Probe => {
    const value: Probe = new Probe();
    value.id = new ObjectID(id);
    value.name = name;
    value.connectionStatus = status;
    return value;
  };

  const EU: string = "5d3e1c3a-3c6f-4c4b-9b1d-2f9f8b0e0a01";
  const US: string = "5d3e1c3a-3c6f-4c4b-9b1d-2f9f8b0e0a02";

  test("each connected one, with its monitors and how many are more than five minutes late", async () => {
    jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([
        probe(EU, " Probe EU ", ProbeConnectionStatus.Connected),
        probe(US, "Probe US", ProbeConnectionStatus.Disconnected),
      ] as never);
    const count: SpyInstance<
      typeof MonitorProbeService.countMonitorProbesLate
    > = jest
      .spyOn(MonitorProbeService, "countMonitorProbesLate")
      .mockResolvedValue(new Map([[EU, { monitors: 120, late: 15 }]]));

    expect(await readGlobalProbeBacklog(NOW)).toEqual({
      hasGlobalProbes: true,
      probes: [{ probeId: EU, probeName: "Probe EU", monitors: 120, late: 15 }],
    });
    expect(count).toHaveBeenCalledTimes(1);
    expect(
      count.mock.calls[0]![0].probeIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([EU]);
    expect(count.mock.calls[0]![0].lateBefore.getTime()).toBe(
      NOW - PROBE_MONITOR_LATE_AFTER_MS,
    );
  });

  test("none connected reads nothing more; none at all says so", async () => {
    const count: SpyInstance<
      typeof MonitorProbeService.countMonitorProbesLate
    > = jest.spyOn(MonitorProbeService, "countMonitorProbesLate");

    jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValueOnce([
        probe(US, "Probe US", ProbeConnectionStatus.Disconnected),
      ] as never)
      .mockResolvedValueOnce([] as never);

    expect(await readGlobalProbeBacklog(NOW)).toEqual({
      hasGlobalProbes: true,
      probes: [],
    });
    expect(await readGlobalProbeBacklog(NOW)).toEqual({
      hasGlobalProbes: false,
      probes: [],
    });
    expect(count).not.toHaveBeenCalled();
  });

  test("a read that fails is unknown, not none", async () => {
    jest
      .spyOn(ProbeService, "findBy")
      .mockRejectedValue(new Error("connection terminated"));

    expect(await readGlobalProbeBacklog(NOW)).toEqual({
      hasGlobalProbes: null,
      probes: null,
    });
  });
});

describe("the telemetry writers", () => {
  test("shed when the last minutes' counter says so, and not when it cannot be read", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue({
      get: jest.fn(async () => {
        return "3";
      }),
    } as never);
    expect(await readTelemetryWriterShedding()).toBe(true);

    jest.spyOn(Redis, "getClient").mockReturnValue({
      get: jest.fn(async () => {
        return null;
      }),
    } as never);
    expect(await readTelemetryWriterShedding()).toBe(false);

    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    expect(await readTelemetryWriterShedding()).toBe(false);
  });
});

describe("ClickHouse's disks (#12783)", () => {
  const GB: number = 1000 * 1000 * 1000;

  test("each replica's disk: its host, its name and its bytes", async () => {
    jest
      .spyOn(ClickhouseCapacity, "getClickhouseDiskSnapshots")
      .mockResolvedValue([
        {
          shardNum: 1,
          host: "chi-oneuptime-0-0",
          diskName: "default",
          path: "/var/lib/clickhouse/",
          freeInBytes: 19 * GB,
          unreservedInBytes: 19 * GB,
          totalInBytes: 100 * GB,
          usedInBytes: 81 * GB,
          utilizationPercent: 81,
        },
      ]);

    expect(await readClickhouseDisks()).toEqual([
      {
        host: "chi-oneuptime-0-0",
        diskName: "default",
        usedBytes: 81 * GB,
        totalBytes: 100 * GB,
      },
    ]);
  });

  test("a ClickHouse that does not answer is null, never no disks", async () => {
    jest
      .spyOn(ClickhouseCapacity, "getClickhouseDiskSnapshots")
      .mockRejectedValue(new Error("ClickHouse is not connected."));

    expect(await readClickhouseDisks()).toBeNull();
  });

  test("the ClickHouse page's switch and threshold for them", async () => {
    const find: SpyInstance<typeof GlobalConfigService.findOneById> = jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue({
        clickhouseCapacityNotificationEnabled: false,
        clickhouseCapacityNotificationThresholdPercent: 70,
      } as never);

    expect(await readClickhouseDiskSettings()).toEqual({
      isNotificationOn: false,
      nearLimitPercent: 70,
    });
    expect(find).toHaveBeenCalledWith(
      expect.objectContaining({
        select: {
          clickhouseCapacityNotificationEnabled: true,
          clickhouseCapacityNotificationThresholdPercent: true,
        },
        props: { isRoot: true },
      }),
    );
  });

  test("on from 80% when nothing is saved, and when the settings cannot be read", async () => {
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValueOnce(null)
      .mockRejectedValueOnce(new Error("connection terminated"));

    for (let read: number = 0; read < 2; read++) {
      expect(await readClickhouseDiskSettings()).toEqual({
        isNotificationOn: true,
        nearLimitPercent: 80,
      });
    }
  });
});

describe("everything the checks read", () => {
  test("each part on its own: one that fails leaves the others read", async () => {
    // Valkey away: its memory, the queues and the shed counter are not read.
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      isInitialized: true,
      query: jest.fn(async () => {
        return [
          { max_connections: "103", reserved_connections: "3", backends: "10" },
        ];
      }),
    } as never);
    jest.spyOn(ProbeService, "findBy").mockResolvedValue([] as never);
    // ClickHouse away too: its disks are not known, and its settings are.
    jest
      .spyOn(ClickhouseCapacity, "getClickhouseDiskSnapshots")
      .mockRejectedValue(new Error("ClickHouse is not connected."));
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      clickhouseCapacityNotificationEnabled: true,
      clickhouseCapacityNotificationThresholdPercent: 85,
    } as never);

    const facts: InstanceCapacityFacts = await readInstanceCapacityFacts(NOW);

    expect(facts).toEqual({
      valkey: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: null,
          maxBytes: null,
        },
      ],
      queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
        return { queue, oldestWaitingMs: null };
      }),
      postgres: { inUse: 10, max: 100 },
      // A test's environment does not tell the size of PostgreSQL's volume (#12766).
      postgresDisk: { totalBytes: null, usedBytes: null },
      clickhouseDisks: null,
      clickhouseDiskSettings: { isNotificationOn: true, nearLimitPercent: 85 },
      probes: [],
      hasGlobalProbes: false,
      isTelemetryWriterShedding: false,
      valkeyRefusePercent: 85,
      // How the server was installed, which its settings are worded for (#12793).
      installKind: getServerInstallKind(process.env),
      // And who runs the background jobs, which the workers' is (#12931).
      queueJobsRunBy: readQueueJobsRunBy(process.env),
      // And the critical queues left to critical workers, whose is theirs (#12914).
      criticalWorkerQueues: WorkerQueues.getCriticalWorkerQueues(process.env),
    });
  });
});
