import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import DeviceManagementConnection from "../../../../Models/DatabaseModels/DeviceManagementConnection";
import Entities from "../../../../Models/DatabaseModels/Index";
import LlmObservabilityConnection from "../../../../Models/DatabaseModels/LlmObservabilityConnection";
import NetworkControllerConnection from "../../../../Models/DatabaseModels/NetworkControllerConnection";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Queue, {
  QueueBulkJobInput,
} from "../../../../Server/Infrastructure/Queue";
import CloudConnectionService from "../../../../Server/Services/CloudConnectionService";
import CloudConnectionScheduler from "../../../../Server/Utils/CloudConnection/CloudConnectionScheduler";
import CloudStreamReader from "../../../../Server/Utils/CloudConnection/CloudStreamReader";
import DueConnectionReads, {
  DUE_CONNECTION_READS_MAX_WORKER_BACKLOG,
  PlannedConnectionClaim,
} from "../../../../Server/Utils/ConnectionReads/DueConnectionReads";
import { DeviceManagementConnectionReadRecord } from "../../../../Server/Utils/DeviceManagement/DeviceManagementConnectionReadMetrics";
import DeviceManagementScheduler from "../../../../Server/Utils/DeviceManagement/DeviceManagementScheduler";
import LlmConnectionScheduler from "../../../../Server/Utils/LlmObservability/LlmConnectionScheduler";
import logger from "../../../../Server/Utils/Logger";
import NetworkControllerScheduler from "../../../../Server/Utils/NetworkController/NetworkControllerScheduler";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import DeviceManagementProvider from "../../../../Types/DeviceManagement/DeviceManagementProvider";
import { JSONObject } from "../../../../Types/JSON";
import LlmConnectionProvider from "../../../../Types/LlmObservability/LlmConnectionProvider";
import NetworkControllerProvider from "../../../../Types/NetworkController/NetworkControllerProvider";
import ObjectID from "../../../../Types/ObjectID";
import {
  expectHeldRowSkipped,
  statementsSentBy,
} from "../../TestingUtils/Postgres/ClaimRowLocks";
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
import type { SpyInstance } from "jest-mock";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * THE CONNECTIONS DUE FOR A READ ARE ALL CLAIMED AND QUEUED, ON POSTGRES
 * (#12343).
 *
 * Each minute the Workers claim the cloud, AI, network controller and
 * device management connections whose read is due, and queue a read of
 * each. Until #12343 each scheduler claimed at most 100 a minute, one
 * statement at a time, most overdue first with NULL - a connection never
 * read, just saved or turned on - last; and the Azure stream reader queued
 * the newest 500 streaming connections and never the rest. Run against a
 * real Postgres, through the services and the schedulers themselves (only
 * the queue is a fake):
 *
 *   - 2,000 due cloud connections are claimed and queued by one tick, in at
 *     most 20 statements, each one its own interval ahead;
 *   - two ticks at once, and four claims of one set, never claim one
 *     connection twice, and leave none due;
 *   - a connection another writer holds is skipped, not waited for, and
 *     claimed once it is free;
 *   - with the Worker queue behind, a tick claims what it has room for,
 *     those never read first: a new connection is not starved by 2,000
 *     overdue ones;
 *   - a connection turned off, deleted or not yet due is left alone;
 *   - reads that cannot be queued are handed back, as they were;
 *   - 600 streaming Azure connections are each queued every minute;
 *   - the AI, network controller and device management schedulers claim
 *     their 600 due connections the same way.
 *
 * Needs only a bare Postgres: CI's Common test job sets the flag for the
 * one test-setup.sh starts. Each connection table is made from its model's
 * column metadata in a schema of its own (search_path holds only that
 * schema), dropped afterwards. Locally, against a throwaway container:
 *
 *   docker run -d --name due-connection-reads-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55433:5432 postgres:15
 *   RUN_POSTGRES_DUE_CONNECTION_READS_TESTS=true \
 *   DUE_CONNECTION_READS_TEST_DATABASE_HOST=127.0.0.1 \
 *   DUE_CONNECTION_READS_TEST_DATABASE_PORT=55433 \
 *   DATABASE_PASSWORD=password \
 *     npx jest --runInBand Tests/Server/Utils/ConnectionReads/DueConnectionReadsPostgres.test.ts
 *   docker rm -f due-connection-reads-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DUE_CONNECTION_READS_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `due_connection_reads_${process.pid}_${Date.now()}`;

type ConnectionModel = { new (): BaseModel };

const MODELS: Array<ConnectionModel> = [
  CloudConnection,
  LlmObservabilityConnection,
  NetworkControllerConnection,
  DeviceManagementConnection,
];

// A claim that waits for a held row fails within this, never hangs.
const LOCK_TIMEOUT_MS: number = 5000;

// A transaction's opening or end, as TypeORM sends them.
const TRANSACTION_CONTROL: RegExp = /^\s*(START TRANSACTION|BEGIN|COMMIT)\b/i;

const NOW: Date = new Date("2026-12-03T10:00:30.000Z");
const PROJECT: string = ObjectID.generate().toString();

function minutesFrom(at: Date, minutes: number): Date {
  return new Date(at.getTime() + minutes * 60 * 1000);
}

// A connection row: what the reads' statements look at, and the rest null.
interface ConnectionRow {
  isEnabled?: boolean | undefined;
  nextPullAt?: Date | null | undefined;
  provider?: string | undefined;
  config?: JSONObject | undefined;
  deletedAt?: Date | null | undefined;
  streamKeyCreatedAt?: Date | null | undefined;
}

describePostgres("claiming the connections due for a read, on Postgres", () => {
  let database: DataSource;
  // The connection ids queued, in the order they were, and each add's size.
  let queued: Array<string>;
  let addSizes: Array<number>;
  // The Worker queue's jobs waiting before the tick: what it adds is on top.
  let waitingBefore: number;
  let isWorkerQueueDraining: boolean;
  let addJobs: SpyInstance<typeof Queue.addJobs>;

  function tableOf(model: ConnectionModel): string {
    return `"${SCHEMA}"."${database.getMetadata(model).tableName}"`;
  }

  // Inserts the rows, 500 to a statement. Answers their ids, in order.
  async function insert(
    model: ConnectionModel,
    rows: Array<ConnectionRow>,
  ): Promise<Array<string>> {
    const metadata: EntityMetadata = database.getMetadata(model);
    const hasStreamKey: boolean = Boolean(
      metadata.findColumnWithPropertyName("streamKeyCreatedAt"),
    );
    const columns: Array<string> = [
      "_id",
      "projectId",
      "name",
      "isEnabled",
      "nextPullAt",
      "provider",
      "config",
      "deletedAt",
      ...(hasStreamKey ? ["streamKeyCreatedAt"] : []),
    ];
    const ids: Array<string> = [];

    for (let at: number = 0; at < rows.length; at += 500) {
      const values: Array<unknown> = [];
      const tuples: Array<string> = rows
        .slice(at, at + 500)
        .map((row: ConnectionRow): string => {
          const id: string = ObjectID.generate().toString();
          ids.push(id);

          const cells: Array<unknown> = [
            id,
            PROJECT,
            `Connection ${ids.length}`,
            row.isEnabled ?? true,
            row.nextPullAt ? row.nextPullAt.toISOString() : null,
            row.provider ?? null,
            row.config ? JSON.stringify(row.config) : null,
            row.deletedAt ? row.deletedAt.toISOString() : null,
            ...(hasStreamKey
              ? [
                  row.streamKeyCreatedAt
                    ? row.streamKeyCreatedAt.toISOString()
                    : null,
                ]
              : []),
          ];

          return `(${cells
            .map((cell: unknown): string => {
              values.push(cell);
              return `$${values.length}`;
            })
            .join(", ")})`;
        });

      await database.query(
        `INSERT INTO ${tableOf(model)} (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES ${tuples.join(", ")}`,
        values,
      );
    }

    return ids;
  }

  // Each row's next read, by id; null for one never set.
  async function nextReads(
    model: ConnectionModel,
  ): Promise<Map<string, Date | null>> {
    const rows: Array<{ _id: string; nextPullAt: Date | null }> =
      await database.query(`SELECT "_id", "nextPullAt" FROM ${tableOf(model)}`);

    return new Map<string, Date | null>(
      rows.map(
        (row: {
          _id: string;
          nextPullAt: Date | null;
        }): [string, Date | null] => {
          return [row._id, row.nextPullAt];
        },
      ),
    );
  }

  function sorted(ids: Array<string>): Array<string> {
    return [...ids].sort();
  }

  // What one call queued: the ids added while it ran.
  async function queuedBy(run: () => Promise<unknown>): Promise<Array<string>> {
    const from: number = queued.length;
    await run();
    return queued.slice(from);
  }

  function due(count: number, row: ConnectionRow = {}): Array<ConnectionRow> {
    return Array.from({ length: count }, (): ConnectionRow => {
      return {
        provider: CloudProvider.Azure,
        nextPullAt: minutesFrom(NOW, -3),
        ...row,
      };
    });
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["DUE_CONNECTION_READS_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["DUE_CONNECTION_READS_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["DUE_CONNECTION_READS_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema: SCHEMA,
      synchronize: false,
      // Several connections, so ticks run at once run at once.
      extra: {
        options: `-c search_path=${SCHEMA} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
        max: 8,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${SCHEMA}"`);

    /*
     * Each model's own columns, typed as TypeORM types them, without the
     * foreign keys: the rows stand alone.
     */
    for (const model of MODELS) {
      const metadata: EntityMetadata = database.getMetadata(model);
      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary) {
          definition += " PRIMARY KEY";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE ${tableOf(model)} (${Array.from(columns.entries())
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(SCHEMA);
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const model of MODELS) {
      await database.query(`TRUNCATE ${tableOf(model)}`);
    }

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    queued = [];
    addSizes = [];
    waitingBefore = 0;
    isWorkerQueueDraining = true;

    addJobs = jest.spyOn(Queue, "addJobs").mockImplementation((async (
      _queue: unknown,
      jobs: Array<QueueBulkJobInput>,
    ): Promise<Array<unknown>> => {
      addSizes.push(jobs.length);

      for (const job of jobs) {
        queued.push(job.data["connectionId"] as string);
      }

      return [];
    }) as never);

    /*
     * A Worker queue that keeps up hands each job to a worker as it comes:
     * nothing waits. One that does not keeps every job this test queued
     * waiting, on top of those waiting before.
     */
    jest
      .spyOn(Queue, "getQueueBacklogSize")
      .mockImplementation((async (): Promise<number> => {
        return isWorkerQueueDraining
          ? waitingBefore
          : waitingBefore + queued.length;
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("2,000 due cloud connections are claimed and queued by one tick, in at most 20 statements", async () => {
    const ids: Array<string> = await insert(CloudConnection, [
      ...due(1000, { provider: CloudProvider.Azure }),
      ...due(500, { provider: CloudProvider.AWS, nextPullAt: null }),
      ...due(500, {
        provider: CloudProvider.GCP,
        config: { readIntervalInMinutes: 30 },
      }),
    ]);

    const run: { result: number; statements: Array<string> } =
      await statementsSentBy((): Promise<number> => {
        return CloudConnectionScheduler.enqueueDueConnections(NOW);
      });

    expect(run.result).toBe(2000);
    // Four reads of 500 and their four claims, and the read that found none left.
    expect(run.statements.length).toBeLessThanOrEqual(20);
    expect(
      run.statements.filter((statement: string): boolean => {
        return statement.includes("FOR NO KEY UPDATE OF c SKIP LOCKED");
      }),
    ).toHaveLength(4);
    // One self-committing statement a claim: no transaction around them.
    expect(
      run.statements.filter((statement: string): boolean => {
        return TRANSACTION_CONTROL.test(statement);
      }),
    ).toEqual([]);

    // Each once, a batch to a Redis round trip.
    expect(sorted(queued)).toEqual(sorted(ids));
    expect(addSizes).toEqual([500, 500, 500, 500]);

    // The ones never read were queued first.
    expect(sorted(queued.slice(0, 500))).toEqual(sorted(ids.slice(1000, 1500)));

    // Each one's next read is one of its own intervals on.
    const next: Map<string, Date | null> = await nextReads(CloudConnection);
    expect(next.get(ids[0]!)).toEqual(minutesFrom(NOW, 5));
    expect(next.get(ids[1000]!)).toEqual(minutesFrom(NOW, 10));
    expect(next.get(ids[1500]!)).toEqual(minutesFrom(NOW, 30));

    // The next tick finds none due: one statement, nothing queued.
    const again: { result: number; statements: Array<string> } =
      await statementsSentBy((): Promise<number> => {
        return CloudConnectionScheduler.enqueueDueConnections(
          minutesFrom(NOW, 1),
        );
      });
    expect(again.result).toBe(0);
    expect(again.statements).toHaveLength(1);
  });

  test("two ticks at once never claim one connection twice, and leave none due", async () => {
    const ids: Array<string> = await insert(CloudConnection, [
      ...due(1200),
      ...due(800, { nextPullAt: null }),
    ]);

    const counts: Array<number> = await Promise.all([
      CloudConnectionScheduler.enqueueDueConnections(NOW),
      CloudConnectionScheduler.enqueueDueConnections(NOW),
    ]);

    expect(counts[0]! + counts[1]!).toBe(2000);
    expect(new Set(queued).size).toBe(queued.length);
    expect(sorted(queued)).toEqual(sorted(ids));

    for (const nextRead of (await nextReads(CloudConnection)).values()) {
      expect(nextRead).toEqual(minutesFrom(NOW, 5));
    }
  });

  test("four claims of one set at once hand each connection to one of them", async () => {
    const ids: Array<string> = await insert(CloudConnection, due(2000));
    const planned: Array<PlannedConnectionClaim<CloudConnection>> = ids.map(
      (id: string): PlannedConnectionClaim<CloudConnection> => {
        const connection: CloudConnection = new CloudConnection();
        connection.id = new ObjectID(id);

        return {
          connection,
          id: connection.id,
          claimedUntil: minutesFrom(NOW, 5),
        };
      },
    );

    const claims: Array<Set<string>> = await Promise.all(
      Array.from({ length: 4 }, (): Promise<Set<string>> => {
        return DueConnectionReads.claim({
          service: CloudConnectionService,
          planned,
          now: NOW,
        });
      }),
    );

    const handedOut: Array<string> = claims.flatMap(
      (claim: Set<string>): Array<string> => {
        return [...claim];
      },
    );

    expect(new Set(handedOut).size).toBe(handedOut.length);
    expect(sorted(handedOut)).toEqual(sorted(ids));
  });

  test("a connection another writer holds is skipped, not waited for, and claimed once it is free", async () => {
    const ids: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -3) },
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -2) },
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -1) },
    ]);

    await expectHeldRowSkipped({
      database,
      schema: SCHEMA,
      table: "CloudConnection",
      held: new ObjectID(ids[1]!),
      free: [new ObjectID(ids[0]!), new ObjectID(ids[2]!)],
      claim: (): Promise<Array<string>> => {
        return queuedBy((): Promise<number> => {
          return CloudConnectionScheduler.enqueueDueConnections(NOW);
        });
      },
    });
  });

  test("with the Worker queue behind, a new connection is claimed before 2,000 overdue ones", async () => {
    const overdue: Array<string> = await insert(
      CloudConnection,
      Array.from({ length: 2000 }, (_value: unknown, index: number) => {
        return {
          provider: CloudProvider.Azure,
          nextPullAt: minutesFrom(NOW, -60 + index / 100),
        };
      }),
    );
    const created: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, nextPullAt: null },
    ]);

    // Room for 100 more waiting jobs, and the workers take none meanwhile.
    isWorkerQueueDraining = false;
    waitingBefore = DUE_CONNECTION_READS_MAX_WORKER_BACKLOG - 100;

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(100);
    expect(queued[0]).toBe(created[0]);
    // Then the most overdue.
    expect(queued.slice(1)).toEqual(overdue.slice(0, 99));

    // Those it had no room for wait, still due, for a tick with room.
    const next: Map<string, Date | null> = await nextReads(CloudConnection);
    expect(next.get(created[0]!)).toEqual(minutesFrom(NOW, 5));
    expect(next.get(overdue[99]!)).toEqual(minutesFrom(NOW, -60 + 99 / 100));

    isWorkerQueueDraining = true;
    waitingBefore = 0;

    expect(
      await CloudConnectionScheduler.enqueueDueConnections(minutesFrom(NOW, 1)),
    ).toBe(1901);
    expect(new Set(queued).size).toBe(2001);
  });

  test("a connection turned off, deleted or not due yet is left alone; one due this instant is claimed", async () => {
    const left: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, isEnabled: false, nextPullAt: null },
      {
        provider: CloudProvider.Azure,
        deletedAt: minutesFrom(NOW, -10),
        nextPullAt: minutesFrom(NOW, -10),
      },
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, 1) },
    ]);
    const claimed: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, nextPullAt: NOW },
    ]);
    const before: Map<string, Date | null> = await nextReads(CloudConnection);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(1);
    expect(queued).toEqual(claimed);

    const after: Map<string, Date | null> = await nextReads(CloudConnection);

    for (const id of left) {
      expect(after.get(id)).toEqual(before.get(id));
    }

    expect(after.get(claimed[0]!)).toEqual(minutesFrom(NOW, 5));
  });

  test("reads that cannot be queued are handed back as they were, and claimed by the next tick", async () => {
    const ids: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, nextPullAt: null },
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -7) },
    ]);
    const before: Map<string, Date | null> = await nextReads(CloudConnection);

    addJobs.mockImplementationOnce((async (): Promise<never> => {
      throw new Error("Redis is not answering");
    }) as never);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(await nextReads(CloudConnection)).toEqual(before);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(2);
    expect(sorted(queued)).toEqual(sorted(ids));
  });

  test("a claim handed back leaves alone a connection something moved on since", async () => {
    const ids: Array<string> = await insert(CloudConnection, [
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -4) },
      { provider: CloudProvider.Azure, nextPullAt: minutesFrom(NOW, -4) },
    ]);
    const claims: Array<PlannedConnectionClaim<CloudConnection>> = ids.map(
      (id: string): PlannedConnectionClaim<CloudConnection> => {
        const connection: CloudConnection = new CloudConnection();
        connection.id = new ObjectID(id);
        connection.nextPullAt = minutesFrom(NOW, -4);

        return {
          connection,
          id: connection.id,
          claimedUntil: minutesFrom(NOW, 5),
        };
      },
    );

    expect(
      sorted([
        ...(await DueConnectionReads.claim({
          service: CloudConnectionService,
          planned: claims,
          now: NOW,
        })),
      ]),
    ).toEqual(sorted(ids));

    // A read of the second one ran meanwhile, and set its next read.
    await database.query(
      `UPDATE ${tableOf(CloudConnection)} SET "nextPullAt" = $1 WHERE "_id" = $2`,
      [minutesFrom(NOW, 6).toISOString(), ids[1]],
    );

    expect([
      ...(await DueConnectionReads.release({
        service: CloudConnectionService,
        claims,
      })),
    ]).toEqual([ids[0]]);

    const next: Map<string, Date | null> = await nextReads(CloudConnection);
    expect(next.get(ids[0]!)).toEqual(minutesFrom(NOW, -4));
    expect(next.get(ids[1]!)).toEqual(minutesFrom(NOW, 6));
  });

  test("600 streaming Azure connections are each queued every minute, and nothing else is", async () => {
    const streaming: Array<string> = await insert(
      CloudConnection,
      due(600, { streamKeyCreatedAt: minutesFrom(NOW, -600) }),
    );
    await insert(CloudConnection, [
      // Not streaming.
      ...due(5),
      // Turned off.
      ...due(5, { isEnabled: false, streamKeyCreatedAt: NOW }),
      // Deleted.
      ...due(5, { deletedAt: NOW, streamKeyCreatedAt: NOW }),
      // Not Azure.
      ...due(5, { provider: CloudProvider.AWS, streamKeyCreatedAt: NOW }),
    ]);

    for (const minute of [0, 1]) {
      const queuedThisMinute: Array<string> = await queuedBy(
        (): Promise<number> => {
          return CloudStreamReader.enqueueDue(minutesFrom(NOW, minute));
        },
      );

      expect(sorted(queuedThisMinute)).toEqual(sorted(streaming));
    }

    // A page to a round trip.
    expect(addSizes).toEqual([500, 100, 500, 100]);
  });

  test("the AI connections' scheduler claims and queues every due one, past the 100 a minute", async () => {
    const ids: Array<string> = await insert(LlmObservabilityConnection, [
      ...due(300, { provider: LlmConnectionProvider.OpenAI }),
      ...due(300, { provider: LlmConnectionProvider.OpenAI, nextPullAt: null }),
    ]);

    expect(await LlmConnectionScheduler.enqueueDueConnections(NOW)).toBe(600);
    expect(sorted(queued)).toEqual(sorted(ids));

    for (const nextRead of (
      await nextReads(LlmObservabilityConnection)
    ).values()) {
      expect(nextRead).toEqual(minutesFrom(NOW, 15));
    }
  });

  test("the network controllers' scheduler claims and queues every due one, past the 100 a minute", async () => {
    const ids: Array<string> = await insert(NetworkControllerConnection, [
      ...due(300, {
        provider: NetworkControllerProvider.Meraki,
        config: { organizationId: "549236", readIntervalInMinutes: 30 },
      }),
      ...due(300, {
        provider: NetworkControllerProvider.Meraki,
        config: { organizationId: "549236" },
        nextPullAt: null,
      }),
    ]);

    expect(await NetworkControllerScheduler.enqueueDueConnections(NOW)).toBe(
      600,
    );
    expect(sorted(queued)).toEqual(sorted(ids));

    const next: Map<string, Date | null> = await nextReads(
      NetworkControllerConnection,
    );
    expect(next.get(ids[0]!)).toEqual(minutesFrom(NOW, 30));
    expect(next.get(ids[300]!)).toEqual(minutesFrom(NOW, 5));
  });

  test("the device managers' scheduler claims and queues every due one, and writes the reading of each that was overdue", async () => {
    const overdue: Array<string> = await insert(
      DeviceManagementConnection,
      due(300, {
        provider: DeviceManagementProvider.Intune,
        config: { readIntervalInMinutes: 30 },
      }),
    );
    const fresh: Array<string> = await insert(
      DeviceManagementConnection,
      due(300, { provider: DeviceManagementProvider.Intune, nextPullAt: null }),
    );
    const written: Array<DeviceManagementConnectionReadRecord> = [];

    expect(
      await DeviceManagementScheduler.enqueueDueConnections(NOW, {
        isTelemetryAllowed: async (): Promise<boolean> => {
          return true;
        },
        recordConnectionReadings: async (
          records: ReadonlyArray<DeviceManagementConnectionReadRecord>,
        ): Promise<number> => {
          written.push(...records);
          return records.length;
        },
      }),
    ).toBe(600);
    expect(sorted(queued)).toEqual(sorted([...overdue, ...fresh]));

    // Those just saved write none: their first read is about to say how they are.
    expect(
      sorted(
        written.map((record: DeviceManagementConnectionReadRecord): string => {
          return record.connectionId.toString();
        }),
      ),
    ).toEqual(sorted(overdue));

    const next: Map<string, Date | null> = await nextReads(
      DeviceManagementConnection,
    );
    expect(next.get(overdue[0]!)).toEqual(minutesFrom(NOW, 30));
    expect(next.get(fresh[0]!)).toEqual(minutesFrom(NOW, 15));
  });
});
