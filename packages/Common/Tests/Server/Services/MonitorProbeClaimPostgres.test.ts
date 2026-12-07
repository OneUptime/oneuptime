import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import MonitorProbeService, {
  ClaimedMonitorProbe,
  MonitorsDueAfterClaim,
} from "../../../Server/Services/MonitorProbeService";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_PER_CLAIM,
  SET_ASIDE_ROUNDS_PER_CLAIM,
  SET_ASIDE_SPREAD_IN_MINUTES,
} from "../../../Server/Utils/Probe/ClaimSetAside";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import logger from "../../../Server/Utils/Logger";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import ClaimedMonitor, {
  PROBE_MONITOR_STEPS_VERSION,
} from "../../../Server/Utils/Probe/ClaimedMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ProbeMonitorsDue, {
  PROBE_MONITORS_DUE_IN_HEADER,
} from "../../../Types/Probe/ProbeMonitorsDue";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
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
import { DataSource, QueryRunner } from "typeorm";
import type { SpyInstance } from "jest-mock";

/*
 * MonitorProbeService.claimMonitorProbesForProbing EXECUTED on Postgres
 * (OneUptime issue #7194).
 *
 * The claim used to be a transaction - SELECT ... FOR UPDATE, each row's
 * next run worked out in Node, an UPDATE, COMMIT - that held every claimed
 * MonitorProbe row across those round trips; a probe result being stored
 * for one of those monitors (MonitorResource's lastMonitoringLog write)
 * queued behind it, and past lock_timeout failed its whole job. Now the due
 * rows are read without a lock, their next runs worked out in Node, and one
 * statement claims those still due that nobody else holds - FOR NO KEY
 * UPDATE SKIP LOCKED - and writes their schedule. The unit suites pin its
 * text; only a database shows that it:
 *
 *   - claims the probe's due rows (never-pinged first), up to the limit, and
 *     writes each one's lastPingAt and the next run of its own interval;
 *   - claims nothing the predicate leaves out (not due, disabled, deleted,
 *     another probe's, an archived or paused monitor, a blocked, suspended
 *     or deleted project);
 *   - skips a row another writer holds instead of waiting for it;
 *   - never hands one row to two claims made at the same moment, and loses
 *     none;
 *   - hands every due row out once, interval after interval, to a probe's
 *     workers claiming again while they are handed full batches, several
 *     at once (#9488), to another probe's beside them, and to a probe that
 *     restarted after a claim - never what it lost, in that interval;
 *   - reads, for many probes in a few statements, when each one's
 *     longest-waiting check was due, by the same rule (what says a probe
 *     is behind, #9488);
 *   - does not hand out a row another instance claimed between this one's
 *     read and its claim;
 *   - sets aside the due rows nothing may probe that its read stepped over,
 *     a quarter of an hour on, and never one it would hand out; skips one
 *     another writer holds; moves no more than SET_ASIDE_PER_CLAIM a round
 *     and SET_ASIDE_ROUNDS_PER_CLAIM rounds a claim;
 *     and makeDueNowForMonitors brings one back, even while a set-aside of
 *     it is in flight;
 *   - after a claim that handed out every monitor that was due, answers
 *     when the probe's next one comes due, by the claim's own rule (#12311).
 *
 * Opt in with RUN_POSTGRES_MONITOR_PROBE_CLAIM_TESTS=true against a Postgres
 * migrated to the current head - the Postgres Schema Drift workflow's
 * database right after its drift check. The MonitorProbe, Monitor and
 * Project tables' STRUCTURE is cloned into a unique schema (search_path
 * holds only that schema) that is dropped afterwards. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * MONITOR_PROBE_CLAIM_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * MONITOR_PROBE_CLAIM_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MONITOR_PROBE_CLAIM_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = ["Project", "Monitor", "MonitorProbe"];

// A claim that waits instead of skipping fails within this, never hangs.
const LOCK_TIMEOUT_MS: number = 5000;

const MINUTE_IN_MS: number = 60 * 1000;

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * MINUTE_IN_MS);
}

describePostgres("claiming monitor probes to check, on Postgres", () => {
  const schema: string = `monitor_probe_claim_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  const PROJECT_ID: ObjectID = ObjectID.generate();
  const PROBE_ID: ObjectID = ObjectID.generate();
  const OTHER_PROBE_ID: ObjectID = ObjectID.generate();

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["MONITOR_PROBE_CLAIM_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["MONITOR_PROBE_CLAIM_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["MONITOR_PROBE_CLAIM_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      /*
       * Several connections, so claims made at once are made at once - and a
       * test that takes them all fails in seconds, not at the run's timeout.
       */
      extra: {
        options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
        max: 8,
        connectionTimeoutMillis: 20000,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );

      // A fixture names only what the statements touch.
      const columns: Array<{ column_name: string }> = await database.query(
        `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name NOT IN ('_id', 'isEnabled')`,
        [schema, table],
      );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }
    }

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    for (const table of [...TABLES].reverse()) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }

    await insertProject(PROJECT_ID, {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function insertProject(
    id: ObjectID,
    data: {
      isBlocked?: boolean;
      subscriptionStatus?: string;
      deletedAt?: Date;
    },
  ): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."Project"
         ("_id", "name", "isBlocked", "paymentProviderSubscriptionStatus", "deletedAt")
       VALUES ($1, $2, $3, $4, $5)`,
      [
        id.toString(),
        `Project ${id.toString()}`,
        data.isBlocked || false,
        data.subscriptionStatus || null,
        data.deletedAt || null,
      ],
    );
  }

  /*
   * A monitor and its row for a probe. Every column the claim reads is
   * given, the rest left to the cloned defaults.
   */
  async function insertMonitorProbe(data: {
    nextPingAt: Date | null;
    monitoringInterval?: string | null;
    probeId?: ObjectID;
    projectId?: ObjectID;
    isEnabled?: boolean;
    deletedAt?: Date;
    // Website unless given.
    monitorType?: MonitorType;
    monitor?: {
      isArchived?: boolean;
      disableActiveMonitoring?: boolean;
      disableActiveMonitoringBecauseOfManualIncident?: boolean;
      disableActiveMonitoringBecauseOfScheduledMaintenanceEvent?: boolean;
      deletedAt?: Date;
    };
  }): Promise<ObjectID> {
    const monitorId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = data.projectId || PROJECT_ID;
    const monitorType: MonitorType = data.monitorType || MonitorType.Website;

    await database.query(
      `INSERT INTO "${schema}"."Monitor"
         ("_id", "projectId", "name", "monitorType", "monitoringInterval",
          "isArchived", "disableActiveMonitoring",
          "disableActiveMonitoringBecauseOfManualIncident",
          "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "deletedAt")
       VALUES ($1, $2, $9, $9, $3, $4, $5, $6, $7, $8)`,
      [
        monitorId.toString(),
        projectId.toString(),
        data.monitoringInterval === undefined
          ? "*/5 * * * *"
          : data.monitoringInterval,
        data.monitor?.isArchived || false,
        data.monitor?.disableActiveMonitoring || false,
        data.monitor?.disableActiveMonitoringBecauseOfManualIncident || false,
        data.monitor
          ?.disableActiveMonitoringBecauseOfScheduledMaintenanceEvent || false,
        data.monitor?.deletedAt || null,
        monitorType,
      ],
    );

    const id: ObjectID = ObjectID.generate();

    await database.query(
      `INSERT INTO "${schema}"."MonitorProbe"
         ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
          "deletedAt", "createdAt", "updatedAt", "version")
       VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now(), 1)`,
      [
        id.toString(),
        projectId.toString(),
        (data.probeId || PROBE_ID).toString(),
        monitorId.toString(),
        data.isEnabled === undefined ? true : data.isEnabled,
        data.nextPingAt,
        data.deletedAt || null,
      ],
    );

    return id;
  }

  async function scheduleOf(
    id: ObjectID,
  ): Promise<{ lastPingAt: Date | null; nextPingAt: Date | null }> {
    const rows: Array<{ lastPingAt: Date | null; nextPingAt: Date | null }> =
      await database.query(
        `SELECT "lastPingAt", "nextPingAt" FROM "${schema}"."MonitorProbe" WHERE "_id" = $1`,
        [id.toString()],
      );
    expect(rows).toHaveLength(1);
    return rows[0]!;
  }

  async function claim(
    limit: number = 50,
    probeId: ObjectID = PROBE_ID,
  ): Promise<Array<string>> {
    const claimed: Array<ClaimedMonitorProbe> =
      await MonitorProbeService.claimMonitorProbesForProbing({
        probeId: probeId,
        limit: limit,
      });

    return claimed
      .map((claimedMonitorProbe: ClaimedMonitorProbe) => {
        return claimedMonitorProbe.monitorProbeId.toString();
      })
      .sort();
  }

  function sorted(ids: Array<ObjectID>): Array<string> {
    return ids
      .map((id: ObjectID) => {
        return id.toString();
      })
      .sort();
  }

  // Set aside by a claim made at `claimedAt`: SET_ASIDE_FOR_MINUTES on, plus the spread.
  function expectSetAside(nextPingAt: Date | null, claimedAt: number): void {
    expect(nextPingAt).not.toBeNull();
    expect(nextPingAt!.getTime()).toBeGreaterThanOrEqual(
      claimedAt + SET_ASIDE_FOR_MINUTES * MINUTE_IN_MS - 1000,
    );
    expect(nextPingAt!.getTime()).toBeLessThanOrEqual(
      Date.now() +
        (SET_ASIDE_FOR_MINUTES + SET_ASIDE_SPREAD_IN_MINUTES) * MINUTE_IN_MS +
        1000,
    );
  }

  async function monitorIdOf(id: ObjectID): Promise<ObjectID> {
    const rows: Array<{ monitorId: string }> = await database.query(
      `SELECT "monitorId" FROM "${schema}"."MonitorProbe" WHERE "_id" = $1`,
      [id.toString()],
    );
    return new ObjectID(rows[0]!.monitorId);
  }

  async function dueCount(): Promise<number> {
    const rows: Array<{ count: number }> = await database.query(
      `SELECT COUNT(*)::int AS "count" FROM "${schema}"."MonitorProbe"
       WHERE "probeId" = $1 AND "isEnabled" = true AND "nextPingAt" <= now()`,
      [PROBE_ID.toString()],
    );
    return rows[0]!.count;
  }

  async function holdRow(
    id: ObjectID,
  ): Promise<{ release: () => Promise<void> }> {
    return await holdRows([id]);
  }

  /*
   * Rows held in one transaction, on one connection: the pool has eight, and
   * the claim under test needs one of its own.
   */
  async function holdRows(
    ids: Array<ObjectID>,
  ): Promise<{ release: () => Promise<void> }> {
    const holder: QueryRunner = database.createQueryRunner();
    await holder.connect();
    await holder.startTransaction();
    await holder.query(
      `SELECT "_id" FROM "${schema}"."MonitorProbe" WHERE "_id" = ANY($1::uuid[]) FOR UPDATE`,
      [
        ids.map((id: ObjectID): string => {
          return id.toString();
        }),
      ],
    );

    return {
      release: async (): Promise<void> => {
        await holder.rollbackTransaction();
        await holder.release();
      },
    };
  }

  test("claims the due rows and writes each one's last ping and the next run of its own interval", async () => {
    const everyFive: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(4),
      monitoringInterval: "*/5 * * * *",
    });
    const alsoEveryFive: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(3),
      monitoringInterval: "*/5 * * * *",
    });
    const everyMinute: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(1),
      monitoringInterval: "* * * * *",
    });
    // Neither cron-parser nor the normaliser reads it: a minute from now.
    const unreadable: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(2),
      monitoringInterval: "banana",
    });

    const before: number = Date.now();

    expect(await claim()).toEqual(
      sorted([everyFive, alsoEveryFive, everyMinute, unreadable]),
    );

    const after: number = Date.now();

    for (const id of [everyFive, alsoEveryFive, everyMinute, unreadable]) {
      const { lastPingAt, nextPingAt } = await scheduleOf(id);

      expect(lastPingAt!.getTime()).toBeGreaterThanOrEqual(before - 1000);
      expect(lastPingAt!.getTime()).toBeLessThanOrEqual(after + 1000);
      expect(nextPingAt!.getTime()).toBeGreaterThan(lastPingAt!.getTime());
    }

    const fiveA: Date = (await scheduleOf(everyFive)).nextPingAt!;
    const fiveB: Date = (await scheduleOf(alsoEveryFive)).nextPingAt!;
    const one: Date = (await scheduleOf(everyMinute)).nextPingAt!;

    // The next five-minute mark, the same for both.
    expect(fiveA.toISOString()).toBe(fiveB.toISOString());
    expect(fiveA.getUTCMinutes() % 5).toBe(0);
    expect(fiveA.getUTCSeconds()).toBe(0);
    expect(fiveA.getTime() - before).toBeLessThanOrEqual(5 * MINUTE_IN_MS);
    expect(one.getTime() - before).toBeLessThanOrEqual(MINUTE_IN_MS);

    // Moved on: nothing is due any more.
    expect(await claim()).toEqual([]);
  });

  /*
   * Nothing the predicate leaves out is ever handed out. What is due on
   * this probe's enabled rows is set aside (setAsideUnprobeable) - see the
   * set-aside tests below - and the rest is not touched at all.
   */
  test("a row the predicate leaves out is never claimed: due on this probe, it is set aside; otherwise left alone", async () => {
    const due: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(1),
    });

    const BLOCKED_PROJECT: ObjectID = ObjectID.generate();
    const SUSPENDED_PROJECT: ObjectID = ObjectID.generate();
    const DELETED_PROJECT: ObjectID = ObjectID.generate();
    await insertProject(BLOCKED_PROJECT, { isBlocked: true });
    await insertProject(SUSPENDED_PROJECT, { subscriptionStatus: "unpaid" });
    await insertProject(DELETED_PROJECT, { deletedAt: minutesAgo(60) });

    const untouched: Array<ObjectID> = [
      // Not due yet.
      await insertMonitorProbe({ nextPingAt: minutesAgo(-2) }),
      // Another probe's.
      await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        probeId: OTHER_PROBE_ID,
      }),
      // Switched off on the monitor: not in the claim's range at all.
      await insertMonitorProbe({ nextPingAt: minutesAgo(1), isEnabled: false }),
    ];

    /*
     * Due before the probeable row: the claim's read steps over them, and
     * the set-aside after it looks at exactly what it stepped over.
     */
    const setAside: Array<ObjectID> = [
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        deletedAt: minutesAgo(5),
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitor: { isArchived: true },
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitor: { disableActiveMonitoring: true },
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitor: { disableActiveMonitoringBecauseOfManualIncident: true },
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitor: {
          disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: true,
        },
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitor: { deletedAt: minutesAgo(5) },
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        projectId: BLOCKED_PROJECT,
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        projectId: SUSPENDED_PROJECT,
      }),
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        projectId: DELETED_PROJECT,
      }),
    ];

    const before: Array<string | null> = [];
    for (const id of untouched) {
      before.push((await scheduleOf(id)).nextPingAt?.toISOString() || null);
    }

    const claimedAt: number = Date.now();

    expect(await claim()).toEqual([due.toString()]);

    for (const [index, id] of untouched.entries()) {
      const { lastPingAt, nextPingAt } = await scheduleOf(id);
      expect(lastPingAt).toBeNull();
      expect(nextPingAt?.toISOString() || null).toBe(before[index]);
    }

    for (const id of setAside) {
      const { lastPingAt, nextPingAt } = await scheduleOf(id);
      expectSetAside(nextPingAt, claimedAt);
      // Still never handed out.
      expect(lastPingAt).toBeNull();
    }
  });

  test("the longest-waiting first, and never more than the limit", async () => {
    const oldest: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(30),
    });
    const middle: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
    });
    const newest: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(1),
    });

    expect(await claim(2)).toEqual(sorted([oldest, middle]));
    expect(await claim(2)).toEqual([newest.toString()]);
  });

  /*
   * A NULL nextPingAt was only ever a legacy row - a new one is due at
   * creation - and the claim's read is a range of `nextPingAt <= now` so it
   * can stop at its LIMIT. The set-aside makes any such row due now, and
   * the next claim hands it out.
   */
  test("a legacy row with no nextPingAt is made due, and handed out by the next claim", async () => {
    const never: ObjectID = await insertMonitorProbe({ nextPingAt: null });
    const due: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(1),
    });

    const before: number = Date.now();

    expect(await claim()).toEqual([due.toString()]);

    const madeDue: Date | null = (await scheduleOf(never)).nextPingAt;
    expect(madeDue).not.toBeNull();
    expect(madeDue!.getTime()).toBeGreaterThanOrEqual(before - 1000);
    expect(madeDue!.getTime()).toBeLessThanOrEqual(Date.now() + 1000);

    expect(await claim()).toEqual([never.toString()]);
  });

  test("a row another writer holds is skipped at once, and claimed once it is free", async () => {
    const held: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
    });
    const free: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
    });
    const lock: { release: () => Promise<void> } = await holdRow(held);

    let whileHeld: Array<string> | "blocked";
    const startedAt: number = Date.now();

    try {
      whileHeld = await Promise.race([
        claim(),
        new Promise<"blocked">((resolve: (value: "blocked") => void) => {
          setTimeout(() => {
            resolve("blocked");
          }, LOCK_TIMEOUT_MS / 2);
        }),
      ]);
    } finally {
      await lock.release();
    }

    expect(whileHeld).toEqual([free.toString()]);
    expect(Date.now() - startedAt).toBeLessThan(LOCK_TIMEOUT_MS / 2);
    expect((await scheduleOf(held)).lastPingAt).toBeNull();
    expect(await claim()).toEqual([held.toString()]);
  });

  test("claims made at the same moment never hand out one row twice, and lose none", async () => {
    const ids: Array<ObjectID> = [];

    for (let index: number = 0; index < 40; index++) {
      ids.push(await insertMonitorProbe({ nextPingAt: minutesAgo(index + 1) }));
    }

    const rounds: Array<Array<string>> = await Promise.all([
      claim(15),
      claim(15),
      claim(15),
      claim(15),
    ]);
    const handedOut: Array<string> = rounds.flat();

    expect(new Set<string>(handedOut).size).toBe(handedOut.length);

    for (const round of rounds) {
      expect(round.length).toBeLessThanOrEqual(15);
    }

    // Whatever a racing claim skipped is still due, for the next one.
    const rest: Array<string> = await claim(100);
    expect([...handedOut, ...rest].sort()).toEqual(sorted(ids));
  });

  /*
   * Issue #10819. The claim used to read the due rows without a lock and
   * claim them in a second statement, so claims for the same probe made at
   * the same moment read the same rows and all but one came back empty - a
   * probe reads an empty batch as "nothing is due" and waits a minute. Now
   * each claim's one statement skips the rows another claim holds and goes
   * on to the next ones: held here, in a transaction of its own, the oldest
   * rows are passed over and the next ones handed out, never nothing.
   */
  test("a claim made while another holds the oldest rows hands out the next ones, never an empty batch", async () => {
    const oldest: Array<ObjectID> = [];
    const next: Array<ObjectID> = [];

    // Two batches' worth held: as many as the old read looked at.
    for (let index: number = 0; index < 10; index++) {
      oldest.push(
        await insertMonitorProbe({ nextPingAt: minutesAgo(30 + index) }),
      );
    }

    for (let index: number = 0; index < 5; index++) {
      next.push(
        await insertMonitorProbe({ nextPingAt: minutesAgo(10 + index) }),
      );
    }

    const holder: { release: () => Promise<void> } = await holdRows(oldest);

    try {
      expect(await claim(5)).toEqual(sorted(next));
    } finally {
      await holder.release();
    }

    // What was held is still due, for the next claim.
    expect(await claim(10)).toEqual(sorted(oldest));
  });

  test("claims for the same probe made at once each hand out a full batch while enough is due", async () => {
    const ids: Array<ObjectID> = [];

    for (let index: number = 0; index < 120; index++) {
      ids.push(await insertMonitorProbe({ nextPingAt: minutesAgo(index + 1) }));
    }

    // Eight at once, on eight connections: each asks for 10 of the 120 due.
    const rounds: Array<Array<string>> = await Promise.all(
      [1, 2, 3, 4, 5, 6, 7, 8].map((): Promise<Array<string>> => {
        return claim(10);
      }),
    );

    for (const round of rounds) {
      expect(round).toHaveLength(10);
    }

    const handedOut: Array<string> = rounds.flat();
    expect(new Set<string>(handedOut).size).toBe(80);
  });

  /*
   * A schedule new to the process is written a minute on by the claim's
   * statement and given its real next run right after, but only where the
   * row still holds what the claim wrote: a monitor made due again in
   * between (makeDueNowForMonitorProbes) stays due.
   */
  test("a monitor made due again between the claim and its schedule's next run stays due", async () => {
    const madeDue: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(3),
      // A schedule no earlier claim of this process has seen.
      monitoringInterval: "*/7 * * * *",
    });

    const realQuery: (
      sql: string,
      params?: Array<unknown>,
    ) => Promise<unknown> = database.manager.query.bind(database.manager);
    let statements: number = 0;

    jest.spyOn(MonitorProbeService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          sql: string,
          params?: Array<unknown>,
        ): Promise<unknown> => {
          statements++;

          if (statements === 2) {
            // Turned back on, say, right after its claim.
            await MonitorProbeService.makeDueNowForMonitorProbes({
              monitorProbeIds: [madeDue],
            });
          }

          return await realQuery(sql, params);
        },
      },
    } as never);

    const before: number = Date.now();
    expect(await claim()).toEqual(sorted([madeDue]));
    jest.restoreAllMocks();

    const { nextPingAt } = await scheduleOf(madeDue);
    expect(nextPingAt!.getTime()).toBeLessThanOrEqual(Date.now());
    expect(nextPingAt!.getTime()).toBeGreaterThanOrEqual(before - 1000);
  });

  /*
   * Once the process has seen a schedule, the claim's own statement writes
   * it: one statement hands monitors out and schedules them.
   */
  test("a schedule the process has seen is written by the claim's statement alone", async () => {
    const first: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(3),
      monitoringInterval: "*/11 * * * *",
    });
    expect(await claim()).toEqual(sorted([first]));

    const second: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(2),
      monitoringInterval: "*/11 * * * *",
    });

    const realQuery: (
      sql: string,
      params?: Array<unknown>,
    ) => Promise<unknown> = database.manager.query.bind(database.manager);
    const executedSql: Array<string> = [];

    jest.spyOn(MonitorProbeService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          sql: string,
          params?: Array<unknown>,
        ): Promise<unknown> => {
          executedSql.push(sql);
          return await realQuery(sql, params);
        },
      },
    } as never);

    expect(await claim()).toEqual(sorted([second]));
    // 1 claim UPDATE (which wrote the known schedule inline) + 1 lock-free monitorSteps SELECT; zero extra UPDATE statements.
    expect(executedSql).toHaveLength(2);
    expect(
      executedSql.filter((sql: string): boolean => {
        return sql.includes('UPDATE "MonitorProbe"');
      }),
    ).toHaveLength(1);
    expect(executedSql[1]).toContain('m."monitorSteps"');
    jest.restoreAllMocks();

    const { nextPingAt } = await scheduleOf(second);
    expect(nextPingAt!.getUTCSeconds()).toBe(0);
    expect(nextPingAt!.getUTCMinutes() % 11).toBe(0);
    expect(nextPingAt!.getTime()).toBeGreaterThan(Date.now());
  });

  /*
   * The point of set-aside: a row nothing may probe stops being due, so the
   * next claim's read no longer steps over it - its cost is its batch, not
   * the probe's paused monitors and suspended projects.
   */
  test("a due row nothing may probe stops being due once a claim has stepped over it", async () => {
    const paused: Array<ObjectID> = [];

    for (let index: number = 0; index < 3; index++) {
      paused.push(
        await insertMonitorProbe({
          nextPingAt: minutesAgo(30 + index),
          monitor: { disableActiveMonitoring: true },
        }),
      );
    }

    const probeable: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(1),
    });

    expect(await dueCount()).toBe(4);

    const claimedAt: number = Date.now();

    expect(await claim()).toEqual([probeable.toString()]);

    expect(await dueCount()).toBe(0);

    for (const id of paused) {
      expectSetAside((await scheduleOf(id)).nextPingAt, claimedAt);
    }
  });

  test("a probeable row the claim had no room for is left due, never set aside", async () => {
    const first: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(3),
    });
    const waiting: Array<ObjectID> = [
      await insertMonitorProbe({ nextPingAt: minutesAgo(2) }),
      await insertMonitorProbe({ nextPingAt: minutesAgo(1) }),
    ];

    const before: Array<string> = [];
    for (const id of waiting) {
      before.push((await scheduleOf(id)).nextPingAt!.toISOString());
    }

    expect(await claim(1)).toEqual([first.toString()]);

    for (const [index, id] of waiting.entries()) {
      expect((await scheduleOf(id)).nextPingAt!.toISOString()).toBe(
        before[index],
      );
    }
  });

  /*
   * The set-aside looks only at what the claim's read stepped over: rows
   * due before the first one it could hand out. One due after it is looked
   * at once it is the oldest.
   */
  test("looks only at what the read stepped over; a row behind the first candidate waits its turn", async () => {
    const pausedAhead: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(20),
      monitor: { disableActiveMonitoring: true },
    });
    const probeable: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
    });
    const pausedBehind: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
      monitor: { isArchived: true },
    });
    const behindAt: string = (
      await scheduleOf(pausedBehind)
    ).nextPingAt!.toISOString();

    const claimedAt: number = Date.now();

    // Partial batch (claimed 1 of limit 2) runs set-aside on what it stepped over, leaving pausedBehind alone.
    expect(await claim(2)).toEqual([probeable.toString()]);
    expectSetAside((await scheduleOf(pausedAhead)).nextPingAt, claimedAt);
    expect((await scheduleOf(pausedBehind)).nextPingAt!.toISOString()).toBe(
      behindAt,
    );

    // Nothing left to hand out: everything due was stepped over.
    expect(await claim(2)).toEqual([]);
    expectSetAside((await scheduleOf(pausedBehind)).nextPingAt, claimedAt);
  });

  test("turning a monitor back on brings its set-aside probe back for the next claim", async () => {
    const paused: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
      monitor: { disableActiveMonitoring: true },
    });
    const alreadyDue: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
      monitor: { disableActiveMonitoring: true },
    });

    expect(await claim()).toEqual([]);
    expect((await scheduleOf(paused)).nextPingAt!.getTime()).toBeGreaterThan(
      Date.now(),
    );

    // The monitor is turned on; MonitorService's hook makes its probes due.
    const monitorId: ObjectID = await monitorIdOf(paused);
    await database.query(
      `UPDATE "${schema}"."Monitor" SET "disableActiveMonitoring" = false WHERE "_id" = $1`,
      [monitorId.toString()],
    );
    await MonitorProbeService.makeDueNowForMonitors({
      monitorIds: [monitorId],
    });

    expect(
      (await scheduleOf(paused)).nextPingAt!.getTime(),
    ).toBeLessThanOrEqual(Date.now());
    expect(await claim()).toEqual([paused.toString()]);

    /*
     * LEAST: a row already due keeps its place in the queue. This one was
     * set aside too, so put it back in the past first.
     */
    const earlier: Date = minutesAgo(30);
    await database.query(
      `UPDATE "${schema}"."MonitorProbe" SET "nextPingAt" = $2 WHERE "_id" = $1`,
      [alreadyDue.toString(), earlier],
    );
    await MonitorProbeService.makeDueNowForMonitors({
      monitorIds: [await monitorIdOf(alreadyDue)],
    });
    expect((await scheduleOf(alreadyDue)).nextPingAt!.getTime()).toBe(
      earlier.getTime(),
    );
  });

  /*
   * Why makeDueNowForMonitors matches every row of the monitor rather than
   * the ones with a nextPingAt in the future: a monitor turned on while a
   * claim is setting its row aside. Its UPDATE waits for that claim's row
   * lock and then writes over the row as the claim left it. Filtered on the
   * future, it would have read the row before the claim's write - still in
   * the past - left it alone, and the monitor would sit set aside.
   */
  test("bringing a probe back waits for a set-aside of it in flight, and wins", async () => {
    const row: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
    });
    const monitorId: ObjectID = await monitorIdOf(row);

    const settingAside: QueryRunner = database.createQueryRunner();
    await settingAside.connect();
    await settingAside.startTransaction();
    await settingAside.query(
      `UPDATE "${schema}"."MonitorProbe" SET "nextPingAt" = now() + interval '15 minutes' WHERE "_id" = $1`,
      [row.toString()],
    );

    let isDone: boolean = false;
    const bringingBack: Promise<void> =
      MonitorProbeService.makeDueNowForMonitors({
        monitorIds: [monitorId],
      }).then(() => {
        isDone = true;
      });

    try {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 300);
      });
      // Waiting for the set-aside's row lock.
      expect(isDone).toBe(false);
    } finally {
      await settingAside.commitTransaction();
      await settingAside.release();
    }

    await bringingBack;

    expect((await scheduleOf(row)).nextPingAt!.getTime()).toBeLessThanOrEqual(
      Date.now(),
    );
  });

  test("the set-aside skips a row another writer holds instead of waiting for it", async () => {
    const held: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
      monitor: { disableActiveMonitoring: true },
    });
    const heldAt: string = (await scheduleOf(held)).nextPingAt!.toISOString();
    const lock: { release: () => Promise<void> } = await holdRow(held);

    const startedAt: number = Date.now();

    try {
      expect(await claim()).toEqual([]);
    } finally {
      await lock.release();
    }

    expect(Date.now() - startedAt).toBeLessThan(LOCK_TIMEOUT_MS / 2);
    expect((await scheduleOf(held)).nextPingAt!.toISOString()).toBe(heldAt);

    const claimedAt: number = Date.now();
    expect(await claim()).toEqual([]);
    expectSetAside((await scheduleOf(held)).nextPingAt, claimedAt);
  });

  /*
   * A claim runs another set-aside round while a round moves a full batch,
   * up to SET_ASIDE_ROUNDS_PER_CLAIM: an upgrade's backlog of rows paused
   * long ago drains in a few claims, and the claim's own work stays bounded.
   */
  test("sets aside at most SET_ASIDE_PER_CLAIM rows a round and SET_ASIDE_ROUNDS_PER_CLAIM rounds a claim; the next claim the rest", async () => {
    const extra: number = 5;
    const perClaim: number = SET_ASIDE_PER_CLAIM * SET_ASIDE_ROUNDS_PER_CLAIM;

    await database.query(
      `WITH "paused" AS (
         INSERT INTO "${schema}"."Monitor"
           ("_id", "projectId", "name", "monitorType", "monitoringInterval",
            "isArchived", "disableActiveMonitoring",
            "disableActiveMonitoringBecauseOfManualIncident",
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
         SELECT gen_random_uuid(), $1, 'Website', 'Website', '* * * * *',
                false, true, false, false
         FROM generate_series(1, $2)
         RETURNING "_id"
       )
       INSERT INTO "${schema}"."MonitorProbe"
         ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
          "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $3, "paused"."_id", true,
              now() - interval '30 minutes', now(), now(), 1
       FROM "paused"`,
      [PROJECT_ID.toString(), perClaim + extra, PROBE_ID.toString()],
    );

    expect(await dueCount()).toBe(perClaim + extra);

    expect(await claim()).toEqual([]);
    expect(await dueCount()).toBe(extra);

    expect(await claim()).toEqual([]);
    expect(await dueCount()).toBe(0);
  });

  /*
   * How a probe asks since #9488: each of its workers claims a batch, and
   * claims again while it is handed a full one, so a probe keeps up with
   * every monitor that is due. Its workers do so at once, and so do the
   * replicas of a probe that runs as several. The claim is what keeps that
   * from handing a monitor out twice for one interval.
   */

  // Monitors that check every minute, due over the last `count` seconds.
  async function insertDueMonitorProbes(count: number): Promise<Array<string>> {
    const rows: Array<{ _id: string }> = await database.query(
      `WITH "monitors" AS (
         INSERT INTO "${schema}"."Monitor"
           ("_id", "projectId", "name", "monitorType", "monitoringInterval",
            "isArchived", "disableActiveMonitoring",
            "disableActiveMonitoringBecauseOfManualIncident",
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
         SELECT gen_random_uuid(), $1, 'Website', 'Website', '* * * * *',
                false, false, false, false
         FROM generate_series(1, $2)
         RETURNING "_id"
       ),
       "numbered" AS (
         SELECT "_id", row_number() OVER () AS "position" FROM "monitors"
       )
       INSERT INTO "${schema}"."MonitorProbe"
         ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
          "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $3, "numbered"."_id", true,
              now() - "numbered"."position" * interval '1 second', now(), now(), 1
       FROM "numbered"
       RETURNING "_id"`,
      [PROJECT_ID.toString(), count, PROBE_ID.toString()],
    );

    return rows.map((row: { _id: string }) => {
      return row._id;
    });
  }

  // One worker's fetching for a minute: batches of 10 until one is short.
  async function claimUntilShort(limit: number = 10): Promise<Array<string>> {
    const handedOut: Array<string> = [];

    for (let round: number = 0; round < 1000; round++) {
      const batch: Array<string> = await claim(limit);

      expect(batch.length).toBeLessThanOrEqual(limit);
      handedOut.push(...batch);

      if (batch.length < limit) {
        break;
      }
    }

    return handedOut;
  }

  // `workers` of them at once.
  async function workersClaimUntilShort(
    workers: number,
  ): Promise<Array<string>> {
    const rounds: Array<Array<string>> = await Promise.all(
      Array.from({ length: workers }, () => {
        return claimUntilShort();
      }),
    );

    return rounds.flat();
  }

  function expectEachOnce(
    handedOut: Array<string>,
    expected: Array<string>,
  ): void {
    expect(new Set<string>(handedOut).size).toBe(handedOut.length);
    expect([...handedOut].sort()).toEqual([...expected].sort());
  }

  test("eight workers claiming again while handed full batches hand every due row out once, interval after interval", async () => {
    const ids: Array<string> = await insertDueMonitorProbes(400);

    for (let interval: number = 1; interval <= 2; interval++) {
      const startedAt: number = Date.now();

      /*
       * Two replicas of four workers. A worker that raced another for the
       * same rows may stop at a short batch with rows still due; its
       * minute's next tick takes them.
       */
      const handedOut: Array<string> = [
        ...(await workersClaimUntilShort(8)),
        ...(await workersClaimUntilShort(1)),
      ];

      expectEachOnce(handedOut, ids);
      expect(await dueCount()).toBe(0);

      // Every row moved on to its next minute, and was stamped as handed out.
      const schedules: Array<{
        lastPingAt: Date | null;
        nextPingAt: Date | null;
      }> = await database.query(
        `SELECT "lastPingAt", "nextPingAt" FROM "${schema}"."MonitorProbe"
         WHERE "probeId" = $1`,
        [PROBE_ID.toString()],
      );

      expect(schedules).toHaveLength(400);

      for (const schedule of schedules) {
        expect(schedule.lastPingAt!.getTime()).toBeGreaterThanOrEqual(
          startedAt - 1000,
        );
        expect(schedule.nextPingAt!.getTime()).toBeGreaterThan(
          schedule.lastPingAt!.getTime(),
        );
        expect(schedule.nextPingAt!.getTime() - Date.now()).toBeLessThanOrEqual(
          MINUTE_IN_MS,
        );
      }

      // The next interval: every row due again.
      await database.query(
        `UPDATE "${schema}"."MonitorProbe" SET "nextPingAt" = now() - interval '1 second'
         WHERE "probeId" = $1`,
        [PROBE_ID.toString()],
      );
    }
  });

  test("the probe's claims stay its own while another probe's workers claim at the same moment", async () => {
    const ids: Array<string> = await insertDueMonitorProbes(120);
    const othersIds: Array<ObjectID> = [];

    for (let index: number = 0; index < 30; index++) {
      othersIds.push(
        await insertMonitorProbe({
          nextPingAt: minutesAgo(index + 1),
          probeId: OTHER_PROBE_ID,
        }),
      );
    }

    const [ours, theirs] = await Promise.all([
      workersClaimUntilShort(4),
      Promise.all(
        Array.from({ length: 4 }, async () => {
          const handedOut: Array<string> = [];

          for (let round: number = 0; round < 100; round++) {
            const batch: Array<string> = await claim(10, OTHER_PROBE_ID);
            handedOut.push(...batch);

            if (batch.length < 10) {
              break;
            }
          }

          return handedOut;
        }),
      ),
    ]);

    expectEachOnce([...ours, ...(await workersClaimUntilShort(1))], ids);

    const theirsHandedOut: Array<string> = theirs.flat();
    expect(new Set<string>(theirsHandedOut).size).toBe(theirsHandedOut.length);
    expect(theirsHandedOut.length).toBeLessThanOrEqual(30);
    for (const id of theirsHandedOut) {
      expect(sorted(othersIds)).toContain(id);
    }
  });

  test("a probe that restarts after its claim gets none of what it lost again that interval", async () => {
    const ids: Array<string> = await insertDueMonitorProbes(60);

    // Handed to the process that restarts before checking them.
    const lost: Array<string> = await claim(50);
    expect(lost).toHaveLength(50);

    // The new process's five workers.
    const afterRestart: Array<string> = await workersClaimUntilShort(5);
    const rest: Array<string> = [
      ...afterRestart,
      ...(await workersClaimUntilShort(1)),
    ];

    for (const id of rest) {
      expect(lost).not.toContain(id);
    }
    expectEachOnce([...lost, ...rest], ids);
  });

  test("rows that come due while the workers claim are handed out once too", async () => {
    const first: Array<string> = await insertDueMonitorProbes(200);

    const [handedOut, late] = await Promise.all([
      workersClaimUntilShort(6),
      (async (): Promise<Array<string>> => {
        // Monitors created, or turned back on, while the claims run.
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 20);
        });
        return await insertDueMonitorProbes(50);
      })(),
    ]);

    expectEachOnce(
      [...handedOut, ...(await workersClaimUntilShort(1))],
      [...first, ...late],
    );
  });

  /*
   * What says a probe is behind (#9488, Types/Probe/ProbeBehind): when its
   * longest-waiting check was due, by the claim's own rule of what may be
   * checked, for every probe in one statement.
   */
  test("reads when each probe's longest-waiting check was due, by the claim's own rule", async () => {
    const IDLE_PROBE_ID: ObjectID = ObjectID.generate();
    const UNKNOWN_PROBE_ID: ObjectID = ObjectID.generate();

    // Nothing may check these: never the longest-waiting check.
    await insertMonitorProbe({
      nextPingAt: minutesAgo(30),
      monitor: { disableActiveMonitoring: true },
    });
    await insertMonitorProbe({ nextPingAt: minutesAgo(25), isEnabled: false });
    await insertMonitorProbe({
      nextPingAt: minutesAgo(20),
      deletedAt: minutesAgo(21),
    });

    const longest: ObjectID = await insertMonitorProbe({
      nextPingAt: minutesAgo(5),
    });
    await insertMonitorProbe({ nextPingAt: minutesAgo(1) });
    // Not due yet.
    await insertMonitorProbe({ nextPingAt: minutesAgo(-3) });
    // Another probe's, due only in the future.
    await insertMonitorProbe({
      nextPingAt: minutesAgo(-1),
      probeId: IDLE_PROBE_ID,
    });

    const read: () => Promise<Map<string, Date | null>> = (): Promise<
      Map<string, Date | null>
    > => {
      return MonitorProbeService.getOldestWaitingCheckDueAt({
        probeIds: [PROBE_ID, IDLE_PROBE_ID, UNKNOWN_PROBE_ID, PROBE_ID],
        dueAt: new Date(),
      });
    };

    let oldest: Map<string, Date | null> = await read();
    const dueAt: Date | null = (await scheduleOf(longest)).nextPingAt;

    expect(oldest.size).toBe(3);
    expect(oldest.get(PROBE_ID.toString())?.getTime()).toBe(dueAt!.getTime());
    expect(oldest.get(IDLE_PROBE_ID.toString())).toBeNull();
    expect(oldest.get(UNKNOWN_PROBE_ID.toString())).toBeNull();

    // Once it is handed out, the next one waits longest.
    expect(await claim(1)).toEqual([longest.toString()]);

    oldest = await read();
    expect(
      Date.now() - oldest.get(PROBE_ID.toString())!.getTime(),
    ).toBeGreaterThanOrEqual(MINUTE_IN_MS - 1000);
    expect(
      Date.now() - oldest.get(PROBE_ID.toString())!.getTime(),
    ).toBeLessThan(2 * MINUTE_IN_MS);

    // Everything handed out: nothing waits.
    await claim(50);
    oldest = await read();
    expect(oldest.get(PROBE_ID.toString())).toBeNull();
  });

  test("reads hundreds of probes in a few statements", async () => {
    const probeIds: Array<ObjectID> = [];

    for (let index: number = 0; index < 1100; index++) {
      probeIds.push(ObjectID.generate());
    }

    await insertMonitorProbe({
      nextPingAt: minutesAgo(3),
      probeId: probeIds[1099]!,
    });

    const realQuery: (
      sql: string,
      params?: Array<unknown>,
    ) => Promise<unknown> = database.manager.query.bind(database.manager);
    let statements: number = 0;

    jest.spyOn(MonitorProbeService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          sql: string,
          params?: Array<unknown>,
        ): Promise<unknown> => {
          statements++;
          return await realQuery(sql, params);
        },
      },
    } as never);

    const oldest: Map<string, Date | null> =
      await MonitorProbeService.getOldestWaitingCheckDueAt({
        probeIds: probeIds,
        dueAt: new Date(),
      });

    expect(statements).toBe(3);
    expect(oldest.size).toBe(1100);
    expect(oldest.get(probeIds[1099]!.toString())).not.toBeNull();
    expect(oldest.get(probeIds[0]!.toString())).toBeNull();
  });

  test("the pending count counts what may be probed and is due by the time asked", async () => {
    await insertMonitorProbe({ nextPingAt: minutesAgo(10) });
    await insertMonitorProbe({ nextPingAt: minutesAgo(1) });
    // Not due, paused, another probe's, switched off: none count.
    await insertMonitorProbe({ nextPingAt: minutesAgo(-5) });
    await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
      monitor: { disableActiveMonitoring: true },
    });
    await insertMonitorProbe({
      nextPingAt: minutesAgo(10),
      probeId: OTHER_PROBE_ID,
    });
    await insertMonitorProbe({ nextPingAt: minutesAgo(10), isEnabled: false });

    await expect(
      MonitorProbeService.countMonitorProbesDueForProbing({
        probeId: PROBE_ID,
        dueAt: new Date(),
      }),
    ).resolves.toBe(2);

    // Waiting for more than two minutes: only the older one.
    await expect(
      MonitorProbeService.countMonitorProbesDueForProbing({
        probeId: PROBE_ID,
        dueAt: minutesAgo(2),
      }),
    ).resolves.toBe(1);
  });

  /*
   * WHAT THE CLAIM HANDS BACK WITH EACH ROW (#11120): the row's monitor, as
   * the probe is handed it, read by the claim's own statement. The route
   * used to read it again after the claim (MonitorProbeService.findBy by
   * _id, selecting the monitor's steps, type, interval and project): what
   * the claim hands back must be to the byte what that read handed out -
   * once the route has taken the criteria out of the steps, as it does
   * before it answers (ClaimedMonitor.stripCriteriaForProbe). The claim now
   * hands most steps out stripped already, kept so on the monitor (#12302).
   */
  describe("each claimed row's monitor, read by the claim itself", () => {
    // A monitor of `monitorType`, its steps as the Dashboard makes them, on the probe.
    async function insertMonitorWithSteps(data: {
      monitorType: MonitorType;
      monitoringInterval: string | null;
      steps: "default" | "none" | "unreadable";
      nextPingAt: Date;
      projectId?: ObjectID;
    }): Promise<{ id: ObjectID; monitorId: ObjectID }> {
      const monitorId: ObjectID = ObjectID.generate();
      const projectId: ObjectID = data.projectId || PROJECT_ID;
      let stored: unknown = null;

      if (data.steps === "default") {
        stored = MonitorSteps.getDatabaseTransformer().to(
          MonitorSteps.getDefaultMonitorSteps({
            defaultMonitorStatusId: ObjectID.generate(),
            monitorType: data.monitorType,
            monitorName: `${data.monitorType} monitor`,
            onlineMonitorStatusId: ObjectID.generate(),
            offlineMonitorStatusId: ObjectID.generate(),
            defaultIncidentSeverityId: ObjectID.generate(),
            defaultAlertSeverityId: ObjectID.generate(),
          }),
        );
      } else if (data.steps === "unreadable") {
        stored = { not: "monitor steps" };
      }

      await database.query(
        `INSERT INTO "${schema}"."Monitor"
           ("_id", "projectId", "name", "monitorType", "monitoringInterval",
            "monitorSteps", "isArchived", "disableActiveMonitoring",
            "disableActiveMonitoringBecauseOfManualIncident",
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")
         VALUES ($1, $2, $3, $4, $5, $6::jsonb, false, false, false, false)`,
        [
          monitorId.toString(),
          projectId.toString(),
          `${data.monitorType} monitor`,
          data.monitorType,
          data.monitoringInterval,
          stored === null ? null : JSON.stringify(stored),
        ],
      );

      const id: ObjectID = ObjectID.generate();

      await database.query(
        `INSERT INTO "${schema}"."MonitorProbe"
           ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
            "createdAt", "updatedAt", "version")
         VALUES ($1, $2, $3, $4, true, $5, now(), now(), 1)`,
        [
          id.toString(),
          projectId.toString(),
          PROBE_ID.toString(),
          monitorId.toString(),
          data.nextPingAt,
        ],
      );

      return { id, monitorId };
    }

    // What the read after the claim handed the probe, as main ran it.
    async function readAsMainDid(
      ids: Array<ObjectID>,
    ): Promise<Map<string, string>> {
      const read: Array<MonitorProbe> = await MonitorProbeService.findBy({
        query: { _id: QueryHelper.any(ids) },
        select: {
          nextPingAt: true,
          probeId: true,
          monitorId: true,
          monitor: {
            monitorSteps: true,
            monitorType: true,
            monitoringInterval: true,
            projectId: true,
          },
        },
        limit: ids.length,
        skip: 0,
        props: { isRoot: true },
      });

      return new Map(
        read.map((monitorProbe: MonitorProbe): [string, string] => {
          return [monitorProbe.id!.toString(), answerOf(monitorProbe.monitor!)];
        }),
      );
    }

    // What the route answers the probe with: the criteria out of the steps.
    function answerOf(monitor: Monitor): string {
      ClaimedMonitor.stripCriteriaForProbe(monitor);

      return JSON.stringify(BaseModel.toJSON(monitor, Monitor));
    }

    function sentAs(claimed: ClaimedMonitorProbe): string {
      return answerOf(claimed.monitor);
    }

    test("each monitor is to the byte what the read after the claim used to hand the probe, whatever its type, schedule and steps", async () => {
      const otherProject: ObjectID = ObjectID.generate();
      await insertProject(otherProject, {});

      const rows: Array<{ id: ObjectID; monitorId: ObjectID }> = [
        await insertMonitorWithSteps({
          monitorType: MonitorType.Website,
          monitoringInterval: "* * * * *",
          steps: "default",
          nextPingAt: minutesAgo(9),
        }),
        await insertMonitorWithSteps({
          monitorType: MonitorType.API,
          monitoringInterval: "*/5 * * * *",
          steps: "default",
          nextPingAt: minutesAgo(8),
          projectId: otherProject,
        }),
        await insertMonitorWithSteps({
          monitorType: MonitorType.Ping,
          monitoringInterval: "*/10 * * * *",
          steps: "default",
          nextPingAt: minutesAgo(7),
        }),
        await insertMonitorWithSteps({
          monitorType: MonitorType.SSLCertificate,
          monitoringInterval: "0 * * * *",
          steps: "default",
          nextPingAt: minutesAgo(6),
        }),
        // No steps, and no interval: NULL, as stored.
        await insertMonitorWithSteps({
          monitorType: MonitorType.Port,
          monitoringInterval: null,
          steps: "none",
          nextPingAt: minutesAgo(5),
        }),
        // Steps that do not read as steps: read as the column reads them.
        await insertMonitorWithSteps({
          monitorType: MonitorType.Website,
          monitoringInterval: "* * * * *",
          steps: "unreadable",
          nextPingAt: minutesAgo(4),
        }),
      ];

      const claimed: Array<ClaimedMonitorProbe> =
        await MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 50,
        });

      // Every row, oldest due first, each with its own monitor.
      expect(
        claimed.map((one: ClaimedMonitorProbe): string => {
          return one.monitorProbeId.toString();
        }),
      ).toEqual(
        rows.map((row: { id: ObjectID }): string => {
          return row.id.toString();
        }),
      );
      expect(
        claimed.map((one: ClaimedMonitorProbe): string => {
          return one.monitor.id!.toString();
        }),
      ).toEqual(
        rows.map((row: { monitorId: ObjectID }): string => {
          return row.monitorId.toString();
        }),
      );

      const before: Map<string, string> = await readAsMainDid(
        rows.map((row: { id: ObjectID }): ObjectID => {
          return row.id;
        }),
      );

      /*
       * Steps that do not read as steps are read as new steps, whose ids
       * are made afresh at every read (MonitorSteps.fromDatabase): two reads
       * of that row agree on everything but those ids.
       */
      const withoutIds: (sent: string | undefined) => string = (
        sent: string | undefined,
      ): string => {
        return String(sent).replace(
          /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g,
          "<id>",
        );
      };

      const expectSentAsBefore: (
        claimedNow: Array<ClaimedMonitorProbe>,
      ) => void = (claimedNow: Array<ClaimedMonitorProbe>): void => {
        expect(claimedNow).toHaveLength(rows.length);

        for (let index: number = 0; index < claimedNow.length; index++) {
          const one: ClaimedMonitorProbe = claimedNow[index]!;
          const asBefore: string | undefined = before.get(
            one.monitorProbeId.toString(),
          );

          if (index === 5) {
            expect(withoutIds(sentAs(one))).toBe(withoutIds(asBefore));
            continue;
          }

          expect({ index, sent: sentAs(one) }).toEqual({
            index,
            sent: asBefore,
          });
        }
      };

      // The NULLs reach the probe as NULLs, as they always did.
      const bare: Monitor = claimed[4]!.monitor;
      expect(bare.monitoringInterval).toBeNull();
      expect(bare.monitorSteps).toBeNull();
      expect(bare.monitorType).toBe(MonitorType.Port);

      expectSentAsBefore(claimed);

      /*
       * The claim kept the steps of each monitor whose steps it could make
       * them from as the probe is handed them (#12302) - not no steps, not
       * steps that are not steps...
       */
      const kept: Array<{ monitorId: string; version: number | null }> =
        await database.query(
          `SELECT "_id" AS "monitorId", "probeMonitorStepsVersion" AS "version"
           FROM "${schema}"."Monitor" WHERE "_id" = ANY($1::uuid[])`,
          [
            rows.map((row: { monitorId: ObjectID }): string => {
              return row.monitorId.toString();
            }),
          ],
        );
      const versions: Map<string, number | null> = new Map(
        kept.map((row: { monitorId: string; version: number | null }) => {
          return [row.monitorId, row.version];
        }),
      );

      expect(
        rows.map((row: { monitorId: ObjectID }): number | null => {
          return versions.get(row.monitorId.toString()) ?? null;
        }),
      ).toEqual([
        PROBE_MONITOR_STEPS_VERSION,
        PROBE_MONITOR_STEPS_VERSION,
        PROBE_MONITOR_STEPS_VERSION,
        PROBE_MONITOR_STEPS_VERSION,
        null,
        null,
      ]);

      // ...and the next claim, handing those out as kept, hands the probe the same, to the byte.
      for (let index: number = 0; index < rows.length; index++) {
        await database.query(
          `UPDATE "${schema}"."MonitorProbe" SET "nextPingAt" = $2 WHERE "_id" = $1`,
          [rows[index]!.id.toString(), minutesAgo(9 - index)],
        );
      }

      expectSentAsBefore(
        await MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 50,
        }),
      );
    });

    test("a claim made while another holds the oldest rows hands out the next ones, each with its own monitor", async () => {
      const rows: Array<{ id: ObjectID; monitorId: ObjectID }> = [];

      for (let index: number = 0; index < 6; index++) {
        rows.push(
          await insertMonitorWithSteps({
            monitorType: MonitorType.Website,
            monitoringInterval: "* * * * *",
            steps: "default",
            nextPingAt: minutesAgo(10 - index),
          }),
        );
      }

      const held: { release: () => Promise<void> } = await holdRows([
        rows[0]!.id,
        rows[1]!.id,
      ]);

      try {
        const claimed: Array<ClaimedMonitorProbe> =
          await MonitorProbeService.claimMonitorProbesForProbing({
            probeId: PROBE_ID,
            limit: 3,
          });

        expect(
          claimed.map((one: ClaimedMonitorProbe): Array<string> => {
            return [one.monitorProbeId.toString(), one.monitor.id!.toString()];
          }),
        ).toEqual(
          rows
            .slice(2, 5)
            .map(
              (row: { id: ObjectID; monitorId: ObjectID }): Array<string> => {
                return [row.id.toString(), row.monitorId.toString()];
              },
            ),
        );
      } finally {
        await held.release();
      }
    });

    test("two claims for the same probe at once hand out each monitor once, each with its own", async () => {
      const rows: Array<{ id: ObjectID; monitorId: ObjectID }> = [];

      for (let index: number = 0; index < 20; index++) {
        rows.push(
          await insertMonitorWithSteps({
            monitorType: MonitorType.Website,
            monitoringInterval: "* * * * *",
            steps: "default",
            nextPingAt: minutesAgo(30 - index),
          }),
        );
      }

      const [first, second] = await Promise.all([
        MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 10,
        }),
        MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 10,
        }),
      ]);

      const monitorOfRow: Map<string, string> = new Map(
        rows.map((row: { id: ObjectID; monitorId: ObjectID }) => {
          return [row.id.toString(), row.monitorId.toString()];
        }),
      );
      const handed: Array<ClaimedMonitorProbe> = [...first!, ...second!];

      expect(first).toHaveLength(10);
      expect(second).toHaveLength(10);
      expectEachOnce(
        handed.map((one: ClaimedMonitorProbe): string => {
          return one.monitorProbeId.toString();
        }),
        rows.map((row: { id: ObjectID }): string => {
          return row.id.toString();
        }),
      );

      for (const one of handed) {
        expect(one.monitor.id!.toString()).toBe(
          monitorOfRow.get(one.monitorProbeId.toString()),
        );
      }
    });

    test("nothing due hands back nothing: the one row the statement answers for its flag carries no monitor", async () => {
      await insertMonitorWithSteps({
        monitorType: MonitorType.Website,
        monitoringInterval: "* * * * *",
        steps: "default",
        nextPingAt: minutesAgo(-5),
      });

      await expect(
        MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 10,
        }),
      ).resolves.toEqual([]);
    });
  });

  /*
   * A CLAIM HELD TO THE SYNTHETIC ROOM THE PROBE SENT (#12299).
   *
   * A probe whose synthetic lane has room for fewer synthetic monitors than
   * it asks for sends that room as syntheticLimit. The claim hands out at
   * most that many synthetic monitors, fills the rest of its batch with
   * other monitors in the claim's order, and leaves the synthetic monitors
   * it did not hand out due, as they were, for the probe's next claim. It
   * used to hand them out anyway - each moved on to its next check - and
   * the probe, with no room to run them, skipped them.
   */
  describe("a claim held to the synthetic room the probe sent (#12299)", () => {
    async function claimHeldTo(data: {
      limit: number;
      syntheticLimit: number | undefined;
    }): Promise<Array<ClaimedMonitorProbe>> {
      return await MonitorProbeService.claimMonitorProbesForProbing({
        probeId: PROBE_ID,
        limit: data.limit,
        syntheticLimit: data.syntheticLimit,
      });
    }

    // `count` rows of `monitorType`, the first due `firstMinutesAgo` ago, each a minute after the one before.
    async function insertDue(data: {
      count: number;
      monitorType: MonitorType;
      firstMinutesAgo: number;
    }): Promise<Array<ObjectID>> {
      const ids: Array<ObjectID> = [];

      for (let index: number = 0; index < data.count; index++) {
        ids.push(
          await insertMonitorProbe({
            nextPingAt: minutesAgo(data.firstMinutesAgo - index / 100),
            monitorType: data.monitorType,
            monitoringInterval: "* * * * *",
          }),
        );
      }

      return ids;
    }

    function idsOf(claimed: Array<ClaimedMonitorProbe>): Array<string> {
      return claimed.map((one: ClaimedMonitorProbe): string => {
        return one.monitorProbeId.toString();
      });
    }

    function stringsOf(ids: Array<ObjectID>): Array<string> {
      return ids.map((id: ObjectID): string => {
        return id.toString();
      });
    }

    function syntheticOf(
      claimed: Array<ClaimedMonitorProbe>,
    ): Array<ClaimedMonitorProbe> {
      return claimed.filter((one: ClaimedMonitorProbe): boolean => {
        return one.monitor.monitorType === MonitorType.SyntheticMonitor;
      });
    }

    async function nextPingAtsOf(
      ids: Array<ObjectID>,
    ): Promise<Array<Date | null>> {
      const nextPingAts: Array<Date | null> = [];
      for (const id of ids) {
        nextPingAts.push((await scheduleOf(id)).nextPingAt);
      }
      return nextPingAts;
    }

    // Each row never handed out, and due when it was before.
    async function expectStillDueAsItWas(
      ids: Array<ObjectID>,
      nextPingAts: Array<Date | null>,
    ): Promise<void> {
      for (const [index, id] of ids.entries()) {
        const { lastPingAt, nextPingAt } = await scheduleOf(id);
        expect(lastPingAt).toBeNull();
        expect(nextPingAt?.toISOString()).toBe(
          nextPingAts[index]?.toISOString(),
        );
      }
    }

    test("with room for 3 synthetic monitors and 10 due, one claim hands out the 3 longest due and fills the rest of its batch with other monitors", async () => {
      const synthetic: Array<ObjectID> = await insertDue({
        count: 10,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 30,
      });
      const website: Array<ObjectID> = await insertDue({
        count: 10,
        monitorType: MonitorType.Website,
        firstMinutesAgo: 15,
      });
      const leftDue: Array<ObjectID> = synthetic.slice(3);
      const leftDueAt: Array<Date | null> = await nextPingAtsOf(leftDue);

      const claimed: Array<ClaimedMonitorProbe> = await claimHeldTo({
        limit: 10,
        syntheticLimit: 3,
      });

      expect(claimed).toHaveLength(10);
      expect(syntheticOf(claimed)).toHaveLength(3);
      // In the claim's order: the three longest-due synthetic, then the seven longest-due others.
      expect(idsOf(claimed)).toEqual(
        stringsOf([...synthetic.slice(0, 3), ...website.slice(0, 7)]),
      );

      // What it did not hand out is due as it was, never handed out.
      await expectStillDueAsItWas(leftDue, leftDueAt);

      // What it handed out moved on.
      for (const id of [...synthetic.slice(0, 3), ...website.slice(0, 7)]) {
        const { lastPingAt, nextPingAt } = await scheduleOf(id);
        expect(lastPingAt).not.toBeNull();
        expect(nextPingAt!.getTime()).toBeGreaterThan(Date.now());
      }
    });

    test("with no synthetic room, a claim hands out only other monitors, leaves every synthetic one due as it was, and sets none of them aside", async () => {
      const synthetic: Array<ObjectID> = await insertDue({
        count: 5,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 20,
      });
      const website: Array<ObjectID> = await insertDue({
        count: 5,
        monitorType: MonitorType.Website,
        firstMinutesAgo: 10,
      });
      const syntheticDueAt: Array<Date | null> = await nextPingAtsOf(synthetic);

      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 0 })),
      ).toEqual(stringsOf(website));

      // Only synthetic monitors are due now: a claim with no room for one hands out nothing...
      expect(await claimHeldTo({ limit: 10, syntheticLimit: 0 })).toEqual([]);
      // ...and leaves them due, not set aside: they may be probed, by a lane with room.
      await expectStillDueAsItWas(synthetic, syntheticDueAt);

      // Once the probe has room, they are handed out, longest due first.
      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 10 })),
      ).toEqual(stringsOf(synthetic));
    });

    test("a synthetic limit as large as the batch, or none at all, claims as a claim always has: the longest due first, whatever their type", async () => {
      const synthetic: Array<ObjectID> = await insertDue({
        count: 4,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 20,
      });
      const website: Array<ObjectID> = await insertDue({
        count: 4,
        monitorType: MonitorType.Website,
        firstMinutesAgo: 10,
      });
      const more: Array<ObjectID> = await insertDue({
        count: 4,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 5,
      });

      expect(idsOf(await claimHeldTo({ limit: 4, syntheticLimit: 4 }))).toEqual(
        stringsOf(synthetic),
      );
      expect(
        idsOf(await claimHeldTo({ limit: 4, syntheticLimit: undefined })),
      ).toEqual(stringsOf(website));
      expect(
        idsOf(await claimHeldTo({ limit: 4, syntheticLimit: 1000 })),
      ).toEqual(stringsOf(more));
    });

    test("a synthetic monitor due after a full batch of others waits its turn, as it would without a limit", async () => {
      const website: Array<ObjectID> = await insertDue({
        count: 20,
        monitorType: MonitorType.Website,
        firstMinutesAgo: 40,
      });
      const synthetic: Array<ObjectID> = await insertDue({
        count: 2,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 10,
      });

      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 5 })),
      ).toEqual(stringsOf(website.slice(0, 10)));
      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 5 })),
      ).toEqual(stringsOf(website.slice(10)));
      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 5 })),
      ).toEqual(stringsOf(synthetic));
    });

    test("monitors of both kinds due in turn: a claim takes its synthetic share and the rest in the claim's order", async () => {
      const synthetic: Array<ObjectID> = [];
      const website: Array<ObjectID> = [];

      // Alternating, each due a minute after the one before.
      for (let index: number = 0; index < 12; index++) {
        const isSynthetic: boolean = index % 2 === 0;
        const id: ObjectID = await insertMonitorProbe({
          nextPingAt: minutesAgo(30 - index),
          monitorType: isSynthetic
            ? MonitorType.SyntheticMonitor
            : MonitorType.Website,
          monitoringInterval: "* * * * *",
        });
        (isSynthetic ? synthetic : website).push(id);
      }

      // The first synthetic, due first, then the first four others.
      expect(idsOf(await claimHeldTo({ limit: 5, syntheticLimit: 1 }))).toEqual(
        stringsOf([synthetic[0]!, ...website.slice(0, 4)]),
      );
    });

    test("claims made at once, each with its own synthetic room, never hand a row out twice, and hand out no more synthetic monitors than their rooms add up to", async () => {
      const synthetic: Array<ObjectID> = [];
      const website: Array<ObjectID> = [];

      for (let index: number = 0; index < 60; index++) {
        const isSynthetic: boolean = index % 2 === 0;
        const id: ObjectID = await insertMonitorProbe({
          nextPingAt: minutesAgo(90 - index),
          monitorType: isSynthetic
            ? MonitorType.SyntheticMonitor
            : MonitorType.Website,
          monitoringInterval: "* * * * *",
        });
        (isSynthetic ? synthetic : website).push(id);
      }

      const claims: Array<Array<ClaimedMonitorProbe>> = await Promise.all(
        [0, 1, 2, 3].map(() => {
          return claimHeldTo({ limit: 10, syntheticLimit: 2 });
        }),
      );

      for (const claim of claims) {
        expect(syntheticOf(claim).length).toBeLessThanOrEqual(2);
      }

      const handedOut: Array<string> = idsOf(claims.flat());

      expect(new Set<string>(handedOut).size).toBe(handedOut.length);
      expect(syntheticOf(claims.flat()).length).toBeLessThanOrEqual(8);

      // The rest of the others, with no synthetic room: each once, none twice.
      for (;;) {
        const more: Array<ClaimedMonitorProbe> = await claimHeldTo({
          limit: 10,
          syntheticLimit: 0,
        });
        expect(syntheticOf(more)).toEqual([]);
        handedOut.push(...idsOf(more));

        if (more.length < 10) {
          break;
        }
      }

      expect(new Set<string>(handedOut).size).toBe(handedOut.length);

      const handedOutSet: Set<string> = new Set<string>(handedOut);

      for (const id of website) {
        expect(handedOutSet.has(id.toString())).toBe(true);
      }

      // Every synthetic monitor not handed out is still due, never handed out: none was lost.
      for (const id of synthetic) {
        if (handedOutSet.has(id.toString())) {
          continue;
        }
        const { lastPingAt, nextPingAt } = await scheduleOf(id);
        expect(lastPingAt).toBeNull();
        expect(nextPingAt!.getTime()).toBeLessThanOrEqual(Date.now());
      }
    });

    test("a synthetic row another writer holds is passed over for the next one, and is handed out once it is let go", async () => {
      const synthetic: Array<ObjectID> = await insertDue({
        count: 3,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 10,
      });

      const held: { release: () => Promise<void> } = await holdRow(
        synthetic[0]!,
      );

      try {
        expect(
          idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 1 })),
        ).toEqual([synthetic[1]!.toString()]);
      } finally {
        await held.release();
      }

      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 5 })),
      ).toEqual(stringsOf([synthetic[0]!, synthetic[2]!]));
    });

    test("a paused monitor due before a synthetic one the limit leaves due is set aside as before; the synthetic one stays due", async () => {
      const paused: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(5),
        monitoringInterval: "* * * * *",
        monitor: { disableActiveMonitoring: true },
      });
      const synthetic: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(4),
        monitorType: MonitorType.SyntheticMonitor,
        monitoringInterval: "* * * * *",
      });
      const website: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(3),
        monitoringInterval: "* * * * *",
      });
      const syntheticDueAt: Array<Date | null> = await nextPingAtsOf([
        synthetic,
      ]);
      const claimedAt: number = Date.now();

      expect(
        idsOf(await claimHeldTo({ limit: 10, syntheticLimit: 0 })),
      ).toEqual([website.toString()]);

      expectSetAside((await scheduleOf(paused)).nextPingAt, claimedAt);
      await expectStillDueAsItWas([synthetic], syntheticDueAt);
    });

    /*
     * A probe with a hundred one-minute synthetic monitors and room for a
     * few at a time: what each claim hands out is what it had room for, and
     * every monitor it did not hand out stays due - none is moved on
     * unchecked, as each one the probe skipped used to be.
     */
    test("a hundred due synthetic monitors and room for a few: each claim hands out what it has room for, and every other one stays due", async () => {
      const synthetic: Array<ObjectID> = await insertDue({
        count: 100,
        monitorType: MonitorType.SyntheticMonitor,
        firstMinutesAgo: 3,
      });
      const handedOut: Set<string> = new Set<string>();

      // Room for 4 at a time, then less as the lane fills, as a probe's would give it.
      for (const room of [4, 3, 0, 2, 1, 0]) {
        const claimed: Array<ClaimedMonitorProbe> = await claimHeldTo({
          limit: 10,
          syntheticLimit: room,
        });

        expect(claimed).toHaveLength(room);

        for (const id of idsOf(claimed)) {
          expect(handedOut.has(id)).toBe(false);
          handedOut.add(id);
        }
      }

      expect(handedOut.size).toBe(10);
      expect(await dueCount()).toBe(90);

      for (const id of synthetic) {
        if (handedOut.has(id.toString())) {
          continue;
        }
        const { lastPingAt, nextPingAt } = await scheduleOf(id);
        expect(lastPingAt).toBeNull();
        expect(nextPingAt!.getTime()).toBeLessThanOrEqual(Date.now());
      }
    });
  });

  /*
   * WHAT THE ANSWER TO A CLAIM SAYS OF THE MONITORS IT LEFT (#12311).
   *
   * Each of a probe's workers asked for its monitors at its moment of
   * every minute - ten asks a minute from a probe with nothing due. The
   * answer to a claim that handed out every monitor that was due now says
   * when the probe's next one comes due, read after the claim by the
   * claim's own rule, and the probe asks then. On a database: that is the
   * soonest of the next runs the claim wrote and the probe's upcoming
   * monitors, never one nothing may probe or another probe's; a claim that
   * may have left some due says nothing; and a monitor made due while the
   * claim ran is due at once.
   */
  describe("what the answer to a claim says of the monitors it left (#12311)", () => {
    async function claimAndAnswer(data: {
      limit: number;
      syntheticLimit?: number | undefined;
    }): Promise<{
      pollStartedAt: Date;
      claimed: Array<ClaimedMonitorProbe>;
      answer: MonitorsDueAfterClaim;
    }> {
      const pollStartedAt: Date = new Date();
      const claimed: Array<ClaimedMonitorProbe> =
        await MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: data.limit,
          syntheticLimit: data.syntheticLimit,
        });

      return {
        pollStartedAt,
        claimed,
        answer: await MonitorProbeService.getMonitorsDueAfterClaim({
          probeId: PROBE_ID,
          pollStartedAt,
          claimed,
          limit: data.limit,
          syntheticLimit: data.syntheticLimit,
        }),
      };
    }

    function idsOf(claimed: Array<ClaimedMonitorProbe>): Array<string> {
      return claimed
        .map((one: ClaimedMonitorProbe): string => {
          return one.monitorProbeId.toString();
        })
        .sort();
    }

    test("everything due handed out: the answer is the soonest next run the claim wrote, or upcoming monitor it may hand out", async () => {
      const everyMinute: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitoringInterval: "* * * * *",
      });
      const everyTen: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitoringInterval: "*/10 * * * *",
      });
      const upcomingAt: Date = new Date(Date.now() + 30 * 1000);
      await insertMonitorProbe({ nextPingAt: upcomingAt });

      // Sooner than all of them, and never the answer: nothing may probe them, or they are not this probe's.
      const soonAt: Date = new Date(Date.now() + 5 * 1000);
      const blockedProjectId: ObjectID = ObjectID.generate();
      await insertProject(blockedProjectId, { isBlocked: true });
      await insertMonitorProbe({
        nextPingAt: soonAt,
        monitor: { disableActiveMonitoring: true },
      });
      await insertMonitorProbe({
        nextPingAt: soonAt,
        monitor: { isArchived: true },
      });
      await insertMonitorProbe({ nextPingAt: soonAt, isEnabled: false });
      await insertMonitorProbe({ nextPingAt: soonAt, deletedAt: new Date() });
      await insertMonitorProbe({
        nextPingAt: soonAt,
        projectId: blockedProjectId,
      });
      await insertMonitorProbe({ nextPingAt: soonAt, probeId: OTHER_PROBE_ID });

      const { pollStartedAt, claimed, answer } = await claimAndAnswer({
        limit: 10,
      });

      expect(idsOf(claimed)).toEqual(sorted([everyMinute, everyTen]));

      const soonest: number = Math.min(
        (await scheduleOf(everyMinute)).nextPingAt!.getTime(),
        (await scheduleOf(everyTen)).nextPingAt!.getTime(),
        upcomingAt.getTime(),
      );

      expect(answer.handedOutEverythingDue).toBe(true);
      expect(answer.nextDueAt?.toISOString()).toBe(
        new Date(soonest).toISOString(),
      );
      // A one-minute monitor's next run: never more than a minute on.
      expect(answer.nextDueAt!.getTime()).toBeGreaterThan(
        pollStartedAt.getTime(),
      );
      expect(
        answer.nextDueAt!.getTime() - pollStartedAt.getTime(),
      ).toBeLessThanOrEqual(MINUTE_IN_MS);
    });

    test("monitors every ten minutes: the answer is the next ten-minute mark, the probe's next ask", async () => {
      await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitoringInterval: "*/10 * * * *",
      });
      await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitoringInterval: "*/10 * * * *",
      });

      const { pollStartedAt, claimed, answer } = await claimAndAnswer({
        limit: 10,
      });

      expect(claimed).toHaveLength(2);
      expect(answer.handedOutEverythingDue).toBe(true);
      expect(answer.nextDueAt!.getUTCMinutes() % 10).toBe(0);
      expect(answer.nextDueAt!.getUTCSeconds()).toBe(0);
      expect(
        answer.nextDueAt!.getTime() - pollStartedAt.getTime(),
      ).toBeLessThanOrEqual(10 * MINUTE_IN_MS);

      // Asked again at once, nothing is due: the same answer.
      const again: {
        claimed: Array<ClaimedMonitorProbe>;
        answer: MonitorsDueAfterClaim;
      } = await claimAndAnswer({ limit: 10 });
      expect(again.claimed).toEqual([]);
      expect(again.answer).toEqual(answer);
    });

    test("a full batch says nothing: the claim may have left some due; the short batch after it says again", async () => {
      for (let index: number = 0; index < 3; index++) {
        await insertMonitorProbe({
          nextPingAt: minutesAgo(1 + index),
          monitoringInterval: "* * * * *",
        });
      }

      const full: {
        claimed: Array<ClaimedMonitorProbe>;
        answer: MonitorsDueAfterClaim;
      } = await claimAndAnswer({ limit: 2 });

      expect(full.claimed).toHaveLength(2);
      expect(full.answer).toEqual({
        handedOutEverythingDue: false,
        nextDueAt: undefined,
      });

      const short: {
        pollStartedAt: Date;
        claimed: Array<ClaimedMonitorProbe>;
        answer: MonitorsDueAfterClaim;
      } = await claimAndAnswer({ limit: 2 });

      expect(short.claimed).toHaveLength(1);
      expect(short.answer.handedOutEverythingDue).toBe(true);
      expect(short.answer.nextDueAt!.getTime()).toBeGreaterThan(
        short.pollStartedAt.getTime(),
      );
    });

    test("held to its synthetic room: as many synthetic monitors as it had room for says nothing, fewer says when the next comes due", async () => {
      await insertMonitorProbe({
        nextPingAt: minutesAgo(3),
        monitorType: MonitorType.SyntheticMonitor,
        monitoringInterval: "* * * * *",
      });
      await insertMonitorProbe({
        nextPingAt: minutesAgo(2),
        monitorType: MonitorType.SyntheticMonitor,
        monitoringInterval: "* * * * *",
      });
      await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitoringInterval: "* * * * *",
      });

      // Room for one: one synthetic handed out, the other left due.
      const heldToOne: {
        claimed: Array<ClaimedMonitorProbe>;
        answer: MonitorsDueAfterClaim;
      } = await claimAndAnswer({ limit: 10, syntheticLimit: 1 });

      expect(heldToOne.claimed).toHaveLength(2);
      expect(heldToOne.answer).toEqual({
        handedOutEverythingDue: false,
        nextDueAt: undefined,
      });

      const roomForFive: {
        claimed: Array<ClaimedMonitorProbe>;
        answer: MonitorsDueAfterClaim;
      } = await claimAndAnswer({ limit: 10, syntheticLimit: 5 });

      expect(roomForFive.claimed).toHaveLength(1);
      expect(roomForFive.answer.handedOutEverythingDue).toBe(true);
      expect(roomForFive.answer.nextDueAt).toBeInstanceOf(Date);
    });

    test("a probe whose every monitor is paused or archived is told none comes due, once its claim has set them aside too", async () => {
      const paused: ObjectID = await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitor: { disableActiveMonitoring: true },
      });
      await insertMonitorProbe({
        nextPingAt: new Date(Date.now() + 2 * MINUTE_IN_MS),
        monitor: { isArchived: true },
      });

      const { claimed, answer } = await claimAndAnswer({ limit: 10 });

      expect(claimed).toEqual([]);
      // Set aside by the claim: due later, and still never the answer.
      expect((await scheduleOf(paused)).nextPingAt!.getTime()).toBeGreaterThan(
        Date.now(),
      );
      expect(answer).toEqual({ handedOutEverythingDue: true, nextDueAt: null });
      expect(
        ProbeMonitorsDue.buildHeader({
          nextDueAt: answer.nextDueAt,
          now: new Date(),
        }),
      ).toEqual({ [PROBE_MONITORS_DUE_IN_HEADER]: "none" });
    });

    test("a monitor made due while the claim ran is due at once in the answer, and its probe is marked pending", async () => {
      const markSpy: SpyInstance<
        typeof ProbePendingWorkHints.markPendingWithoutWaiting
      > = jest
        .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
        .mockImplementation(() => {});

      await insertMonitorProbe({
        nextPingAt: minutesAgo(1),
        monitoringInterval: "*/10 * * * *",
      });
      const later: ObjectID = await insertMonitorProbe({
        nextPingAt: new Date(Date.now() + 8 * MINUTE_IN_MS),
      });
      const thirdProbeId: ObjectID = ObjectID.generate();

      // The same monitor on two more probes: switched off on one of them.
      for (const other of [
        { probeId: OTHER_PROBE_ID, isEnabled: false },
        { probeId: thirdProbeId, isEnabled: true },
      ]) {
        await database.query(
          `INSERT INTO "${schema}"."MonitorProbe"
             ("_id", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt",
              "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, now(), now(), 1)`,
          [
            ObjectID.generate().toString(),
            PROJECT_ID.toString(),
            other.probeId.toString(),
            (await monitorIdOf(later)).toString(),
            other.isEnabled,
            new Date(Date.now() + 8 * MINUTE_IN_MS),
          ],
        );
      }

      const pollStartedAt: Date = new Date();
      const claimed: Array<ClaimedMonitorProbe> =
        await MonitorProbeService.claimMonitorProbesForProbing({
          probeId: PROBE_ID,
          limit: 10,
        });
      expect(claimed).toHaveLength(1);

      // "Check now" on the monitor, before the answer is read.
      await MonitorProbeService.makeDueNowForMonitors({
        monitorIds: [await monitorIdOf(later)],
      });

      // Each probe it is switched on for, once; not the one it is switched off on.
      expect(
        markSpy.mock.calls
          .map((call: Array<unknown>): string => {
            return `${String(call[0])} ${String(call[1])}`;
          })
          .sort(),
      ).toEqual(
        [
          `${PROBE_ID.toString()} ${ProbePendingWorkFeature.Monitors}`,
          `${thirdProbeId.toString()} ${ProbePendingWorkFeature.Monitors}`,
        ].sort(),
      );

      const answer: MonitorsDueAfterClaim =
        await MonitorProbeService.getMonitorsDueAfterClaim({
          probeId: PROBE_ID,
          pollStartedAt,
          claimed,
          limit: 10,
          syntheticLimit: undefined,
        });

      expect(answer.nextDueAt?.toISOString()).toBe(
        (await scheduleOf(later)).nextPingAt!.toISOString(),
      );
      expect(answer.nextDueAt!.getTime()).toBeLessThanOrEqual(Date.now());
      expect(
        ProbeMonitorsDue.buildHeader({
          nextDueAt: answer.nextDueAt,
          now: new Date(),
        }),
      ).toEqual({ [PROBE_MONITORS_DUE_IN_HEADER]: "0" });
    });
  });
});
