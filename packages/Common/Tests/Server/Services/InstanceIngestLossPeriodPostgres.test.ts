import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(() => {
        return false;
      }),
      checkConnnectionStatus: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger");

import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import InstanceIngestLossPeriodService, {
  IngestLossPeriod,
  IngestLossStretch,
} from "../../../Server/Services/InstanceIngestLossPeriodService";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { RECEIVING_PERIOD_RETENTION_IN_DAYS } from "../../../Server/Services/InstanceReceivingPeriodService";
import ReceivingCoverage, {
  TelemetryEvaluationPlan,
} from "../../../Server/Utils/Telemetry/ReceivingCoverage";
import TelemetryIngestBacklog from "../../../Server/Utils/Telemetry/TelemetryIngestBacklog";
import ObjectID from "../../../Types/ObjectID";
import {
  RECEIVING_GAP_THRESHOLD_MS,
  ReceivingGap,
  ReceivingGapReason,
} from "../../../Utils/Telemetry/ReceivingGaps";
import { DataSource } from "typeorm";

/*
 * The ingest-loss ledger's SQL against a migrated Postgres (2026-11-27):
 * telemetry OneUptime answered 2xx and then could not store.
 *
 * Opt in with RUN_POSTGRES_INSTANCE_INGEST_LOSS_TESTS=true against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_INSTANCE_INGEST_LOSS_TESTS=true \
 *   INSTANCE_INGEST_LOSS_TEST_DATABASE_HOST=127.0.0.1 \
 *   INSTANCE_INGEST_LOSS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/InstanceIngestLossPeriodPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. It
 * works on a structure-only clone (LIKE ... INCLUDING ALL) of
 * InstanceIngestLossPeriod - and of InstanceReceivingPeriod, which
 * ReceivingCoverage reads beside it - in a uniquely named schema that is
 * dropped afterwards.
 *
 * What it pins, as Postgres runs the statements:
 *   - the first loss starts a stretch reaching back to the lost batch's
 *     arrival and up to the database's now; later losses extend it, back to
 *     an earlier arrival and forward to now;
 *   - a loss after more than RECEIVING_GAP_THRESHOLD_MS starts a new stretch;
 *   - many workers recording at once converge on one stretch;
 *   - an arrival in the future (a worker's clock ahead) is read as now;
 *   - reading a window returns the stretches overlapping it, oldest first;
 *   - pruning removes only stretches older than the retention;
 *   - ReceivingCoverage reads a stretch as time OneUptime was not receiving;
 *   - a stretch keeps how many batches were lost in it and why, added up
 *     by every write to it; one begun before they were kept keeps no count
 *     of its batches (#12761);
 *   - before the migration that adds them, a loss is still recorded and
 *     stretches are still read, without them;
 *   - a loss of the queue's Valkey names the queues that held jobs then,
 *     the most each was seen to hold by any process that saw it, and before
 *     the migration that adds them, the stretch is recorded naming none
 *     (#12773).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_INSTANCE_INGEST_LOSS_TESTS"] === "true"
    ? describe
    : describe.skip;

const SECOND: number = 1_000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

describePostgres("The ingest-loss ledger on Postgres", () => {
  const schema: string = `instance_ingest_loss_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;

  let database: DataSource;

  async function databaseNow(): Promise<Date> {
    const rows: Array<{ now: Date }> = await database.query(
      `SELECT now() AS "now"`,
    );
    return new Date(rows[0]!.now);
  }

  /*
   * Seeded rows carry the clock of the statement that wrote them, a moment
   * before the test reads the clock again.
   */
  function expectNear(actual: Date, expected: Date): void {
    expect(Math.abs(actual.getTime() - expected.getTime())).toBeLessThan(
      5 * SECOND,
    );
  }

  async function allStretches(): Promise<Array<IngestLossPeriod>> {
    const rows: Array<{ startedAt: Date; lastLostAt: Date }> =
      await database.query(
        `SELECT "startedAt", "lastLostAt" FROM "${schema}"."InstanceIngestLossPeriod" ORDER BY "startedAt" ASC`,
      );
    return rows.map((row: { startedAt: Date; lastLostAt: Date }) => {
      return {
        startedAt: new Date(row.startedAt),
        lastLostAt: new Date(row.lastLostAt),
      };
    });
  }

  // Stretches whose times are offsets from the database's clock.
  async function seedStretches(
    stretches: Array<[startedAgoMs: number, lastLostAgoMs: number]>,
  ): Promise<void> {
    const values: Array<string> = [];
    const parameters: Array<number> = [];

    for (const [startedAgoMs, lastLostAgoMs] of stretches) {
      values.push(
        `(now() - make_interval(secs => $${parameters.length + 1}), now() - make_interval(secs => $${parameters.length + 2}), 1)`,
      );
      parameters.push(startedAgoMs / 1000, lastLostAgoMs / 1000);
    }

    await database.query(
      `INSERT INTO "${schema}"."InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "version")
       VALUES ${values.join(", ")}`,
      parameters,
    );
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["INSTANCE_INGEST_LOSS_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["INSTANCE_INGEST_LOSS_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["INSTANCE_INGEST_LOSS_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."InstanceIngestLossPeriod" (LIKE public."InstanceIngestLossPeriod" INCLUDING ALL)`,
    );
    await database.query(
      `CREATE TABLE "${schema}"."InstanceReceivingPeriod" (LIKE public."InstanceReceivingPeriod" INCLUDING ALL)`,
    );

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    jest
      .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
      .mockResolvedValue(null);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    await database.query(`DELETE FROM "${schema}"."InstanceIngestLossPeriod"`);
    await database.query(`DELETE FROM "${schema}"."InstanceReceivingPeriod"`);
    ReceivingCoverage.clearCache();
  });

  test("the first loss starts a stretch from the lost batch's arrival to now, on the database's clock", async () => {
    const now: Date = await databaseNow();
    const arrivedAt: Date = new Date(now.getTime() - 20 * MINUTE);

    expect(await InstanceIngestLossPeriodService.recordLoss(arrivedAt)).toBe(
      true,
    );

    const [stretch] = await allStretches();
    expect(stretch!.startedAt).toEqual(arrivedAt);
    expect(
      Math.abs(stretch!.lastLostAt.getTime() - now.getTime()),
    ).toBeLessThan(5 * SECOND);
  });

  test("a later loss extends the stretch back to an earlier arrival and forward to now", async () => {
    await seedStretches([[20 * MINUTE, 30 * SECOND]]);
    const before: Array<IngestLossPeriod> = await allStretches();
    const now: Date = await databaseNow();

    // A batch that arrived earlier still, lost just now.
    expect(
      await InstanceIngestLossPeriodService.recordLoss(
        new Date(now.getTime() - 45 * MINUTE),
      ),
    ).toBe(false);

    // And one that arrived within the stretch: it moves nothing back.
    expect(
      await InstanceIngestLossPeriodService.recordLoss(
        new Date(now.getTime() - 5 * MINUTE),
      ),
    ).toBe(false);

    const after: Array<IngestLossPeriod> = await allStretches();
    expect(after).toHaveLength(1);
    expect(after[0]!.startedAt).toEqual(new Date(now.getTime() - 45 * MINUTE));
    expect(after[0]!.lastLostAt.getTime()).toBeGreaterThan(
      before[0]!.lastLostAt.getTime(),
    );
  });

  test("a loss after more than the gap threshold starts a new stretch", async () => {
    await seedStretches([[2 * HOUR, RECEIVING_GAP_THRESHOLD_MS + 30 * SECOND]]);
    const now: Date = await databaseNow();

    expect(
      await InstanceIngestLossPeriodService.recordLoss(
        new Date(now.getTime() - MINUTE),
      ),
    ).toBe(true);

    expect(await allStretches()).toHaveLength(2);
  });

  test("many workers recording losses at once converge on one stretch", async () => {
    const now: Date = await databaseNow();
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 10 * MINUTE),
    );

    await Promise.all(
      Array.from({ length: 12 }, (_: unknown, index: number) => {
        return InstanceIngestLossPeriodService.recordLoss(
          new Date(now.getTime() - (index + 1) * MINUTE),
        );
      }),
    );

    const stretches: Array<IngestLossPeriod> = await allStretches();
    expect(stretches).toHaveLength(1);
    expect(stretches[0]!.startedAt).toEqual(
      new Date(now.getTime() - 12 * MINUTE),
    );
  });

  test("an arrival in the future - a worker whose clock is ahead - is read as now", async () => {
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() + HOUR),
    );

    const [stretch] = await allStretches();
    expect(stretch!.startedAt.getTime()).toBeLessThanOrEqual(
      stretch!.lastLostAt.getTime(),
    );
    expect(Math.abs(stretch!.startedAt.getTime() - now.getTime())).toBeLessThan(
      5 * SECOND,
    );
  });

  test("a window reads the stretches overlapping it, oldest first, and nothing else", async () => {
    await seedStretches([
      [5 * HOUR, 4 * HOUR],
      [3 * HOUR, 2 * HOUR],
      [50 * MINUTE, 40 * MINUTE],
    ]);
    const now: Date = await databaseNow();

    const read: Array<IngestLossPeriod> =
      await InstanceIngestLossPeriodService.readLossPeriods({
        startsAt: new Date(now.getTime() - 150 * MINUTE),
        endsAt: new Date(now.getTime() - 30 * MINUTE),
      });

    expect(read).toHaveLength(2);
    expectNear(read[0]!.startedAt, new Date(now.getTime() - 3 * HOUR));
    expectNear(read[1]!.startedAt, new Date(now.getTime() - 50 * MINUTE));
  });

  test("pruning removes only stretches older than the retention", async () => {
    await seedStretches([
      [
        (RECEIVING_PERIOD_RETENTION_IN_DAYS + 2) * DAY,
        (RECEIVING_PERIOD_RETENTION_IN_DAYS + 1) * DAY,
      ],
      [3 * DAY, 2 * DAY],
    ]);

    expect(await InstanceIngestLossPeriodService.pruneOldPeriods()).toBe(1);
    expect(await allStretches()).toHaveLength(1);
  });

  test("ReceivingCoverage reads a stretch as time OneUptime was not receiving, and a telemetry check over it waits", async () => {
    const now: Date = await databaseNow();
    await database.query(
      `INSERT INTO "${schema}"."InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
       VALUES (now() - make_interval(secs => $1), now(), 1)`,
      [(2 * DAY) / 1000],
    );
    // Batches that arrived from 20 to 2 minutes ago were lost.
    await seedStretches([[20 * MINUTE, 2 * MINUTE]]);

    const gaps: Array<ReceivingGap> = await ReceivingCoverage.getGaps({
      startsAt: new Date(now.getTime() - HOUR),
      endsAt: now,
      now,
    });

    expect(gaps).toHaveLength(1);
    expect(gaps[0]!.reason).toBe(ReceivingGapReason.NotReceiving);
    expectNear(gaps[0]!.startsAt, new Date(now.getTime() - 20 * MINUTE));
    expectNear(gaps[0]!.endsAt, new Date(now.getTime() - 2 * MINUTE));

    const plan: TelemetryEvaluationPlan =
      await ReceivingCoverage.planTelemetryEvaluation({
        windowInMs: 5 * MINUTE,
        now,
      });

    expect(plan.evaluate).toBe(false);
    expect(plan.deferredBecause).toBe(ReceivingGapReason.NotReceiving);
  });

  async function readCounts(): Promise<
    Array<{ lostBatches: string | null; reasons: unknown }>
  > {
    return await database.query(
      `SELECT "lostBatches", "reasons" FROM "${schema}"."InstanceIngestLossPeriod" ORDER BY "startedAt" ASC`,
    );
  }

  test("a stretch keeps how many batches were lost in it and why, added up by every write to it (#12761)", async () => {
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 10 * MINUTE),
      {
        lostBatches: 3,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 3 },
      },
    );
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 5 * MINUTE),
      {
        lostBatches: 2,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 1,
          [TelemetryIngestLossReason.BodyExpired]: 1,
          [TelemetryIngestLossReason.QueueLost]: 1,
        },
      },
    );
    // A process still running the earlier version adds nothing, and takes nothing away.
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
    );

    const rows: Array<{ lostBatches: string | null; reasons: unknown }> =
      await readCounts();

    expect(rows).toHaveLength(1);
    expect(Number(rows[0]!.lostBatches)).toBe(5);
    expect(rows[0]!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 4,
      [TelemetryIngestLossReason.BodyExpired]: 1,
      [TelemetryIngestLossReason.QueueLost]: 1,
    });

    const [stretch] = await InstanceIngestLossPeriodService.readLossStretches({
      startsAt: new Date(now.getTime() - HOUR),
      endsAt: now,
    });

    expect(stretch!.lostBatches).toBe(5);
    expect(stretch!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 4,
      [TelemetryIngestLossReason.BodyExpired]: 1,
      [TelemetryIngestLossReason.QueueLost]: 1,
    });
  });

  test("many workers adding to one stretch at once lose none of each other's counts", async () => {
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 10 * MINUTE),
      {
        lostBatches: 1,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 1 },
      },
    );

    await Promise.all(
      Array.from({ length: 12 }, (_: unknown, index: number) => {
        return InstanceIngestLossPeriodService.recordLoss(
          new Date(now.getTime() - (index + 1) * MINUTE),
          {
            lostBatches: 2,
            reasons: { [TelemetryIngestLossReason.StorageRefused]: 2 },
          },
        );
      }),
    );

    const rows: Array<{ lostBatches: string | null; reasons: unknown }> =
      await readCounts();

    expect(rows).toHaveLength(1);
    expect(Number(rows[0]!.lostBatches)).toBe(25);
    expect(rows[0]!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 25,
    });
  });

  test("a stretch begun before the counts were kept keeps no count of its batches, as any would leave out what it lost before; its reasons are added", async () => {
    await seedStretches([[20 * MINUTE, 30 * SECOND]]);
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 7,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 7 },
      },
    );

    const rows: Array<{ lostBatches: string | null; reasons: unknown }> =
      await readCounts();

    expect(rows).toHaveLength(1);
    expect(rows[0]!.lostBatches).toBe(null);
    expect(rows[0]!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 7,
    });

    const [stretch] = await InstanceIngestLossPeriodService.readLossStretches({
      startsAt: new Date(now.getTime() - HOUR),
      endsAt: now,
    });

    expect(stretch!.lostBatches).toBe(null);
  });

  test("a count kept as anything but a whole number is left out when added to, and a count never passes the most", async () => {
    const now: Date = await databaseNow();
    await database.query(
      `INSERT INTO "${schema}"."InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "lostBatches", "reasons", "version")
       VALUES (now() - interval '5 minutes', now() - interval '30 seconds', 999999999999999999, '{"storage-refused": "x", "body-expired": 999999999999999999}'::jsonb, 1)`,
    );

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 5,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 5,
          [TelemetryIngestLossReason.BodyExpired]: 5,
        },
      },
    );

    const rows: Array<{ lostBatches: string | null; reasons: unknown }> =
      await readCounts();

    // The most a stretch counts: 10^15, which a JavaScript number reads exactly.
    expect(rows[0]!.lostBatches).toBe("1000000000000000");
    expect(rows[0]!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 5,
      [TelemetryIngestLossReason.BodyExpired]: 5,
    });
  });

  test("a window reads the stretches with their counts, oldest first", async () => {
    await seedStretches([[5 * HOUR, 4 * HOUR]]);
    const now: Date = await databaseNow();
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 3 * MINUTE),
      {
        lostBatches: 1,
        reasons: { [TelemetryIngestLossReason.BodyExpired]: 1 },
      },
    );

    const read: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches({
        startsAt: new Date(now.getTime() - 6 * HOUR),
        endsAt: now,
      });

    expect(read).toHaveLength(2);
    expectNear(read[0]!.startedAt, new Date(now.getTime() - 5 * HOUR));
    expect(read[0]!.lostBatches).toBe(null);
    expect(read[0]!.reasons).toBe(null);
    expect(read[1]!.lostBatches).toBe(1);
    expect(read[1]!.reasons).toEqual({
      [TelemetryIngestLossReason.BodyExpired]: 1,
    });
  });

  test("before the migration that adds the counts, a loss is still recorded and the stretches are still read", async () => {
    await database.query(
      `ALTER TABLE "${schema}"."InstanceIngestLossPeriod" DROP COLUMN "lostBatches", DROP COLUMN "reasons"`,
    );

    try {
      const now: Date = await databaseNow();

      expect(
        await InstanceIngestLossPeriodService.recordLoss(
          new Date(now.getTime() - 2 * MINUTE),
          {
            lostBatches: 1,
            reasons: { [TelemetryIngestLossReason.StorageRefused]: 1 },
          },
        ),
      ).toBe(true);

      expect(await allStretches()).toHaveLength(1);

      const read: Array<IngestLossStretch> =
        await InstanceIngestLossPeriodService.readLossStretches({
          startsAt: new Date(now.getTime() - HOUR),
          endsAt: now,
        });

      expect(read).toHaveLength(1);
      expect(read[0]!.lostBatches).toBe(null);
      expect(read[0]!.reasons).toBe(null);

      // What ReceivingCoverage reads never asked for them.
      expect(
        await InstanceIngestLossPeriodService.readLossPeriods({
          startsAt: new Date(now.getTime() - HOUR),
          endsAt: now,
        }),
      ).toHaveLength(1);
    } finally {
      await database.query(
        `ALTER TABLE "${schema}"."InstanceIngestLossPeriod" ADD "lostBatches" bigint, ADD "reasons" jsonb`,
      );
    }
  });

  async function readLostQueues(): Promise<Array<unknown>> {
    const rows: Array<{ lostQueues: unknown }> = await database.query(
      `SELECT "lostQueues" FROM "${schema}"."InstanceIngestLossPeriod" ORDER BY "startedAt" ASC`,
    );
    return rows.map((row: { lostQueues: unknown }) => {
      return row.lostQueues;
    });
  }

  test("a loss of the queue's Valkey names the queues that held jobs then, the most each was seen to hold (#12773)", async () => {
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
        lostQueues: { WorkerNotifications: 42, Workflow: 3 },
      },
    );
    // Another process saw the same loss, from a look a moment apart.
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - 2 * MINUTE),
      {
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
        lostQueues: { WorkerNotifications: 40, Runbook: 2 },
      },
    );

    expect(await readLostQueues()).toEqual([
      { WorkerNotifications: 42, Workflow: 3, Runbook: 2 },
    ]);

    const [stretch] = await InstanceIngestLossPeriodService.readLossStretches({
      startsAt: new Date(now.getTime() - HOUR),
      endsAt: now,
    });

    expect(stretch!.lostQueues).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
      Runbook: 2,
    });
    expect(stretch!.reasons).toEqual({
      [TelemetryIngestLossReason.QueueLost]: 2,
    });
  });

  test("many processes naming the queues at once keep the most each saw", async () => {
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
      },
    );

    await Promise.all(
      Array.from({ length: 12 }, (_: unknown, index: number) => {
        return InstanceIngestLossPeriodService.recordLoss(
          new Date(now.getTime() - MINUTE),
          {
            lostBatches: 0,
            reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
            lostQueues: {
              WorkerNotifications: 30 + index,
              [`Queue${index}`]: 1,
            },
          },
        );
      }),
    );

    const [lostQueues] = await readLostQueues();

    expect(lostQueues).toEqual({
      WorkerNotifications: 41,
      ...Object.fromEntries(
        Array.from({ length: 12 }, (_: unknown, index: number) => {
          return [`Queue${index}`, 1];
        }),
      ),
    });
  });

  test("what a stretch names already that is no count is left out when it is named again, and a count never passes the most", async () => {
    await database.query(
      `INSERT INTO "${schema}"."InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "lostQueues", "version")
       VALUES (now() - interval '5 minutes', now() - interval '30 seconds', '{"Workflow": "x", "Worker": 9999999999999999, "Runbook": -2}'::jsonb, 1)`,
    );
    const now: Date = await databaseNow();

    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
        lostQueues: { Workflow: 2 },
      },
    );

    expect(await readLostQueues()).toEqual([
      { Workflow: 2, Worker: 1_000_000_000_000_000 },
    ]);

    // Kept as anything but an object, it is read as naming none.
    await database.query(
      `UPDATE "${schema}"."InstanceIngestLossPeriod" SET "lostQueues" = '[1, 2]'::jsonb`,
    );
    await InstanceIngestLossPeriodService.recordLoss(
      new Date(now.getTime() - MINUTE),
      {
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
        lostQueues: { Telemetry: 7 },
      },
    );

    expect(await readLostQueues()).toEqual([{ Telemetry: 7 }]);
  });

  test("before the migration that adds the queues, a loss is still recorded and the stretches are still read with their counts", async () => {
    await database.query(
      `ALTER TABLE "${schema}"."InstanceIngestLossPeriod" DROP COLUMN "lostQueues"`,
    );

    try {
      const now: Date = await databaseNow();

      expect(
        await InstanceIngestLossPeriodService.recordLoss(
          new Date(now.getTime() - 2 * MINUTE),
          {
            lostBatches: 1,
            reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
            lostQueues: { WorkerNotifications: 42 },
          },
        ),
      ).toBe(true);

      const read: Array<IngestLossStretch> =
        await InstanceIngestLossPeriodService.readLossStretches({
          startsAt: new Date(now.getTime() - HOUR),
          endsAt: now,
        });

      expect(read).toHaveLength(1);
      expect(read[0]!.lostBatches).toBe(1);
      expect(read[0]!.reasons).toEqual({
        [TelemetryIngestLossReason.QueueLost]: 1,
      });
      expect(read[0]).not.toHaveProperty("lostQueues");
    } finally {
      await database.query(
        `ALTER TABLE "${schema}"."InstanceIngestLossPeriod" ADD "lostQueues" jsonb`,
      );
    }
  });
});
