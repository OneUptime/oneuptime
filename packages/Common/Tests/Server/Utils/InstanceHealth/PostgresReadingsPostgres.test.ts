import {
  MIGRATION_ADVISORY_LOCK_IDS,
  PostgresQuery,
  getPostgresSessionsSql,
  readPostgresBloatedTable,
  readPostgresLockWaits,
  readPostgresVacuumHolders,
} from "../../../../Server/Utils/InstanceHealth/PostgresReadings";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthPostgresSnapshot,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthPostgresBloatedTable,
  InstallationHealthPostgresLockWaits,
  InstallationHealthPostgresVacuumHolders,
} from "../../../../Types/InstallationHealth/PostgresFindings";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import { Client } from "pg";

/*
 * What the doctor reads of PostgreSQL, against a real one (#12780,
 * #12771): the sessions, locks, waits, transactions and statistics are
 * PostgreSQL's own, so the statements are checked where they run, not
 * against a stand-in.
 *
 * Opt in with RUN_POSTGRES_HEALTH_READINGS_TESTS=true:
 *
 *   RUN_POSTGRES_HEALTH_READINGS_TESTS=true \
 *   POSTGRES_HEALTH_TEST_DATABASE_HOST=127.0.0.1 \
 *   POSTGRES_HEALTH_TEST_DATABASE_PORT=5432 \
 *   POSTGRES_HEALTH_TEST_DATABASE_NAME=scratch \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/InstanceHealth/PostgresReadingsPostgres.test.ts
 *
 * Everything it creates lives in uniquely named schemas that are dropped
 * afterwards, among them a table of 5 million rows, deleted. It takes the
 * migrations' advisory locks for a few seconds: point it at a database no
 * OneUptime is migrating.
 */
// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_HEALTH_READINGS_TESTS"] === "true"
    ? describe
    : describe.skip;

const CONNECTION: {
  host: string;
  port: number;
  user: string;
  password: string;
  database: string;
} = {
  host: process.env["POSTGRES_HEALTH_TEST_DATABASE_HOST"] || "localhost",
  port: Number(process.env["POSTGRES_HEALTH_TEST_DATABASE_PORT"] || "5400"),
  user: process.env["DATABASE_USERNAME"] || "postgres",
  password: process.env["DATABASE_PASSWORD"] || "password",
  database:
    process.env["POSTGRES_HEALTH_TEST_DATABASE_NAME"] ||
    process.env["DATABASE_NAME"] ||
    "oneuptimedb",
};

const SCHEMA: string = `health_readings_${ObjectID.generate()
  .toString()
  .replace(/-/g, "")
  .slice(0, 12)}`;

// A wait counts once it has lasted this long: POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS, and a little.
const COUNTED_WAIT_MS: number = 31_500;

const clients: Array<Client> = [];

const connect: (applicationName: string) => Promise<Client> = async (
  applicationName: string,
): Promise<Client> => {
  const client: Client = new Client({
    ...CONNECTION,
    application_name: applicationName,
  });

  // A session the test ends on purpose reports it here, not as a crash.
  client.on("error", (): void => {});
  await client.connect();
  clients.push(client);

  return client;
};

const pidOf: (client: Client) => Promise<number> = async (
  client: Client,
): Promise<number> => {
  return (await client.query("SELECT pg_backend_pid() AS pid")).rows[0].pid;
};

const sleep: (ms: number) => Promise<void> = (ms: number): Promise<void> => {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
};

// What OneUptime Health finds of PostgreSQL as the doctor read it.
const findingsOf: (
  postgres: InstallationHealthPostgresSnapshot,
) => Array<InstallationHealthFinding> = (
  postgres: InstallationHealthPostgresSnapshot,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.postgresHealthFindings({
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "1.0.0",
      latest: "1.0.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    postgresHealth: postgres,
  });
};

// Runs a statement that waits, without waiting for it: its error, if any, is kept.
const startWaiting: (client: Client, sql: string) => Promise<unknown> = (
  client: Client,
  sql: string,
): Promise<unknown> => {
  return client.query(sql).catch((err: unknown): unknown => {
    return err;
  });
};

describePostgres("PostgreSQL's lock waits, on a real PostgreSQL", () => {
  let reader: Client;
  let query: PostgresQuery;

  beforeAll(async () => {
    reader = await connect("health-test-doctor");
    query = async (sql: string): Promise<unknown> => {
      return (await reader.query(sql)).rows;
    };

    await reader.query(`CREATE SCHEMA ${SCHEMA}`);
    await reader.query(
      `CREATE TABLE ${SCHEMA}.monitor (id int PRIMARY KEY, n int NOT NULL)`,
    );
    await reader.query(`INSERT INTO ${SCHEMA}.monitor VALUES (1, 0)`);
    await reader.query(`CREATE TABLE ${SCHEMA}.incident (id int)`);
  });

  afterEach(async () => {
    // Every session but the reader's ends with its test.
    while (clients.length > 1) {
      await clients
        .pop()!
        .end()
        .catch((): void => {});
    }
  });

  afterAll(async () => {
    await reader.query(`DROP SCHEMA IF EXISTS ${SCHEMA} CASCADE`);
    await reader.end();
    clients.length = 0;
  });

  test("five sessions blocked for a minute by an open transaction's row lock are a Fix naming its pid; replicas waiting for the migration lock never count", async () => {
    // An operator's psql left in a transaction that holds a row lock.
    const holder: Client = await connect("psql");
    const holderPid: number = await pidOf(holder);

    await holder.query("BEGIN");
    await holder.query(`UPDATE ${SCHEMA}.monitor SET n = n + 1 WHERE id = 1`);

    const waits: Array<Promise<unknown>> = [];

    for (let i: number = 0; i < 5; i++) {
      const waiter: Client = await connect("oneuptime");
      waits.push(
        startWaiting(
          waiter,
          `UPDATE ${SCHEMA}.monitor SET n = n + 1 WHERE id = 1`,
        ),
      );
    }

    // A replica migrating, holding the data migrations' lock, and three waiting their turn.
    const migrating: Client = await connect("oneuptime");
    const migratingPid: number = await pidOf(migrating);

    await migrating.query(
      `SELECT pg_advisory_lock(${MIGRATION_ADVISORY_LOCK_IDS[0]})`,
    );

    for (let i: number = 0; i < 3; i++) {
      const replica: Client = await connect("oneuptime");
      waits.push(
        startWaiting(
          replica,
          `SELECT pg_advisory_lock(${MIGRATION_ADVISORY_LOCK_IDS[0]})`,
        ),
      );
    }

    // The migration's own lock on a table, which a query waits behind.
    await migrating.query("BEGIN");
    await migrating.query(
      `LOCK TABLE ${SCHEMA}.incident IN ACCESS EXCLUSIVE MODE`,
    );

    const behindMigration: Client = await connect("oneuptime");
    waits.push(
      startWaiting(behindMigration, `SELECT count(*) FROM ${SCHEMA}.incident`),
    );

    await sleep(1000);

    // Waits shorter than 30 seconds: no finding.
    const early: InstallationHealthPostgresLockWaits =
      await readPostgresLockWaits(query);

    expect(early.waitingLong).toBe(0);
    expect(early.blocker).toBeNull();
    expect(early.advisoryWaits).toBe(3);
    expect(early.advisoryHolder?.pid).toBe(migratingPid);
    expect(early.advisoryHolder?.isMigration).toBe(true);
    expect(findingsOf({ lockWaits: early })).toEqual([]);

    await sleep(COUNTED_WAIT_MS);

    const late: InstallationHealthPostgresLockWaits =
      await readPostgresLockWaits(query);

    // The five behind the row lock and the one behind the migration's table lock.
    expect(late.waitingLong).toBe(6);
    expect(late.waitingVeryLong).toBe(0);
    expect(late.longestWaitSeconds).toBeGreaterThan(30);
    expect(late.blocker).toMatchObject({
      pid: holderPid,
      application: "psql",
      user: CONNECTION.user,
      state: "idle in transaction",
      isMigration: false,
    });
    // Waiting for more than 30 seconds, the replicas still do not count.
    expect(late.advisoryWaits).toBe(3);

    const findings: Array<InstallationHealthFinding> = findingsOf({
      lockWaits: late,
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.PostgresBlockedQueries,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.sentence).toContain(`pid ${holderPid} (psql, `);
    expect(findings[0]!.fixSentence).toContain(
      `SELECT pg_terminate_backend(${holderPid})`,
    );

    // The migration's session is told by its lock.
    const sessions: Array<{ pid: number; is_migration: boolean }> =
      (await query(
        getPostgresSessionsSql([migratingPid, holderPid]),
      )) as Array<{ pid: number; is_migration: boolean }>;

    expect(
      sessions.find((session: { pid: number }): boolean => {
        return session.pid === migratingPid;
      })?.is_migration,
    ).toBe(true);
    expect(
      sessions.find((session: { pid: number }): boolean => {
        return session.pid === holderPid;
      })?.is_migration,
    ).toBe(false);

    // Ending the session that holds the row lock lets its waiters go.
    await reader.query("SELECT pg_terminate_backend($1)", [holderPid]);
    await migrating.query("COMMIT");
    await migrating.query(
      `SELECT pg_advisory_unlock(${MIGRATION_ADVISORY_LOCK_IDS[0]})`,
    );
    await sleep(500);

    const after: InstallationHealthPostgresLockWaits =
      await readPostgresLockWaits(query);

    expect(after.waitingLong).toBe(0);
    expect(after.blocker).toBeNull();

    // The five waited for the row lock, not in vain: each of them updated it.
    await Promise.all(waits.slice(0, 5));
    expect(
      (await reader.query(`SELECT n FROM ${SCHEMA}.monitor WHERE id = 1`))
        .rows[0].n,
    ).toBe(5);
  }, 90_000);
});

describePostgres(
  "What holds vacuum back, and a table it has not cleaned, on a real PostgreSQL (#12771)",
  () => {
    const VACUUM_SCHEMA: string = `${SCHEMA}_vacuum`;
    let reader: Client;
    let query: PostgresQuery;

    // Waits until `isDone` says so, for at most `ms`.
    const waitFor: (
      isDone: () => Promise<boolean>,
      ms: number,
    ) => Promise<void> = async (
      isDone: () => Promise<boolean>,
      ms: number,
    ): Promise<void> => {
      const until: number = Date.now() + ms;

      while (!(await isDone()) && Date.now() < until) {
        await sleep(100);
      }
    };

    beforeAll(async () => {
      reader = await connect("health-test-doctor");
      query = async (sql: string): Promise<unknown> => {
        return (await reader.query(sql)).rows;
      };

      await reader.query(`CREATE SCHEMA ${VACUUM_SCHEMA}`);
    });

    afterEach(async () => {
      // Every session but the reader's ends with its test.
      while (clients.length > 1) {
        await clients
          .pop()!
          .end()
          .catch((): void => {});
      }
    });

    afterAll(async () => {
      await reader.query(`DROP SCHEMA IF EXISTS ${VACUUM_SCHEMA} CASCADE`);
      await reader.end();
      clients.length = 0;
    });

    test("a session idle in BEGIN after txid_current() is named by its pid and application an hour on, and is gone once ended", async () => {
      const holder: Client = await connect("psql");
      const holderPid: number = await pidOf(holder);

      await holder.query("BEGIN");
      await holder.query("SELECT txid_current()");

      const read: InstallationHealthPostgresVacuumHolders =
        await readPostgresVacuumHolders(query);

      expect(read.oldestTransaction).toMatchObject({
        pid: holderPid,
        application: "psql",
        user: CONNECTION.user,
        state: "idle in transaction",
        isMigration: false,
      });
      expect(read.oldestTransaction!.transactionSeconds).toBeGreaterThanOrEqual(
        0,
      );
      // Its transaction ID holds vacuum back, though it holds no snapshot between statements.
      expect(read.oldestTransaction!.xminAge).not.toBeNull();
      expect(read.oldestSnapshot?.pid).toBe(holderPid);

      // Open for a moment: nothing to say yet.
      expect(findingsOf({ vacuumHolders: read })).toEqual([]);

      // An hour on, as the next check would read it.
      const anHourOn: InstallationHealthPostgresVacuumHolders = {
        ...read,
        oldestTransaction: {
          ...read.oldestTransaction!,
          transactionSeconds:
            read.oldestTransaction!.transactionSeconds! + 3600,
        },
      };
      const findings: Array<InstallationHealthFinding> = findingsOf({
        vacuumHolders: anHourOn,
      });

      expect(findings).toHaveLength(1);
      expect(findings[0]!.id).toBe(
        InstallationHealthFindingId.PostgresLongTransaction,
      );
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[0]!.sentence).toContain(`pid ${holderPid} (psql, `);
      expect(findings[0]!.fixSentence).toContain(
        `SELECT pg_terminate_backend(${holderPid})`,
      );

      // Ended, it is gone at the next check.
      await reader.query("SELECT pg_terminate_backend($1)", [holderPid]);
      await waitFor(async (): Promise<boolean> => {
        return (
          (
            await reader.query(
              "SELECT count(*)::int AS n FROM pg_stat_activity WHERE pid = $1",
              [holderPid],
            )
          ).rows[0].n === 0
        );
      }, 5000);

      const after: InstallationHealthPostgresVacuumHolders =
        await readPostgresVacuumHolders(query);

      expect(after.oldestTransaction?.pid).not.toBe(holderPid);
      expect(after.oldestSnapshot?.pid).not.toBe(holderPid);
      expect(findingsOf({ vacuumHolders: after })).toEqual([]);
    }, 30_000);

    test("a table with 5 million dead rows vacuum has not cleaned is named, and VACUUM clears it", async () => {
      const writer: Client = await connect("health-test-writer");

      await writer.query(
        `CREATE TABLE ${VACUUM_SCHEMA}.monitor_log (id int) WITH (autovacuum_enabled = false)`,
      );
      await writer.query(
        `INSERT INTO ${VACUUM_SCHEMA}.monitor_log SELECT generate_series(1, 5000000)`,
      );
      await writer.query(`DELETE FROM ${VACUUM_SCHEMA}.monitor_log`);
      // A session hands its counts to PostgreSQL's statistics as it ends.
      await writer.end();
      clients.pop();

      let table: InstallationHealthPostgresBloatedTable | null = null;

      await waitFor(async (): Promise<boolean> => {
        table = await readPostgresBloatedTable(query);
        return table !== null;
      }, 10_000);

      expect(table).toEqual({
        table: `${VACUUM_SCHEMA}.monitor_log`,
        deadRows: 5_000_000,
        liveRows: 0,
        vacuumedSecondsAgo: null,
      });

      const findings: Array<InstallationHealthFinding> = findingsOf({
        bloatedTable: table,
      });

      expect(findings).toHaveLength(1);
      expect(findings[0]!.id).toBe(
        InstallationHealthFindingId.PostgresTableBloat,
      );
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[0]!.sentence).toBe(
        `PostgreSQL table ${VACUUM_SCHEMA}.monitor_log holds 5 million dead rows, more than a fifth of its live rows, and PostgreSQL has no record of vacuuming it.`,
      );
      expect(findings[0]!.fixSentence).toContain(
        `VACUUM (VERBOSE, ANALYZE) ${VACUUM_SCHEMA}.monitor_log`,
      );

      await reader.query(`VACUUM ${VACUUM_SCHEMA}.monitor_log`);

      expect(await readPostgresBloatedTable(query)).toBeNull();
    }, 120_000);

    test("the added statements take under 100 ms on a database with 300 tables", async () => {
      await reader.query(`DO $$
BEGIN
  FOR i IN 1..300 LOOP
    EXECUTE format('CREATE TABLE %I.%I (id int PRIMARY KEY, n int)', '${VACUUM_SCHEMA}', 'table_' || i);
    EXECUTE format('INSERT INTO %I.%I VALUES (1, 1)', '${VACUUM_SCHEMA}', 'table_' || i);
  END LOOP;
END $$`);

      expect(
        (
          await reader.query(
            "SELECT count(*)::int AS n FROM pg_stat_user_tables",
          )
        ).rows[0].n,
      ).toBeGreaterThanOrEqual(300);

      // A session holding a transaction open, so each part has a row to read.
      const holder: Client = await connect("psql");

      await holder.query("BEGIN");
      await holder.query("SELECT txid_current()");

      // The fastest of three, after a first run: the statements' own time.
      const timed: (read: () => Promise<unknown>) => Promise<number> = async (
        read: () => Promise<unknown>,
      ): Promise<number> => {
        await read();

        const times: Array<number> = [];

        for (let i: number = 0; i < 3; i++) {
          const start: number = Date.now();

          await read();
          times.push(Date.now() - start);
        }

        return Math.min(...times);
      };

      expect(
        await timed((): Promise<unknown> => {
          return readPostgresVacuumHolders(query);
        }),
      ).toBeLessThan(100);
      expect(
        await timed((): Promise<unknown> => {
          return readPostgresBloatedTable(query);
        }),
      ).toBeLessThan(100);
    }, 60_000);
  },
);
