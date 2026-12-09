import {
  SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunnerLock";
import {
  MIGRATION_ADVISORY_LOCK_IDS,
  POSTGRES_BLOATED_TABLE_SQL,
  POSTGRES_CONNECTION_COUNTS_SQL,
  POSTGRES_DATABASES_SIZE_SQL,
  POSTGRES_IDLE_SLOT_SQL,
  POSTGRES_LOCK_WAITERS_SQL,
  POSTGRES_VACUUM_HOLDERS_SQL,
  POSTGRES_WAL_SIZE_SQL,
  POSTGRES_WRAPAROUND_AGES_SQL,
  PostgresQuery,
  getAdvisoryLockParts,
  getPostgresSessionsSql,
  readPostgresBloatedTable,
  readPostgresConnectionCounts,
  readPostgresDatabasesSize,
  readPostgresIdleSlot,
  readPostgresLockWaits,
  readPostgresVacuumHolders,
  readPostgresWalSize,
  readPostgresWraparoundAges,
} from "../../../../Server/Utils/InstanceHealth/PostgresReadings";
import {
  POSTGRES_BLOAT_DEAD_ROWS,
  POSTGRES_BLOAT_DEAD_SHARE,
  POSTGRES_BLOAT_NOT_VACUUMED_SECONDS,
} from "../../../../Types/InstallationHealth/PostgresFindings";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * WHAT ONEUPTIME READS OF ITS POSTGRESQL, ONE WAY EVERYWHERE (#12770): the
 * doctor, Health > Capacity, the master admins' alerts and the Enterprise
 * check ask these, so they count connections and wraparound alike.
 */

// A query that answers `rows` to every statement, and keeps them.
const answering: (rows: unknown) => Mock<PostgresQuery> = (
  rows: unknown,
): Mock<PostgresQuery> => {
  return jest.fn<PostgresQuery>(async (): Promise<unknown> => {
    return rows;
  });
};

describe("PostgreSQL's connections", () => {
  test("are every role's backends, which pg_stat_activity masks from a role without pg_read_all_stats", async () => {
    /*
     * OneUptime holds 25 connections, and the managed service's monitoring
     * and replication roles 20 more, whose backend type pg_stat_activity
     * masks: numbackends counts all 45.
     */
    const query: Mock<PostgresQuery> = answering([
      { max_connections: 100, reserved_connections: 3, backends: "45" },
    ]);

    expect(await readPostgresConnectionCounts(query)).toEqual({
      maxConnections: 100,
      reservedConnections: 3,
      usableConnections: 97,
      backends: 45,
    });

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toBe(POSTGRES_CONNECTION_COUNTS_SQL);
    expect(sql).toContain("sum(numbackends)");
    expect(sql).toContain("FROM pg_stat_database");
    // No count by backend type, which another role's masked backends drop out of.
    expect(sql).not.toContain("backend_type");
    expect(sql).not.toContain("pg_stat_activity");
  });

  test("are a share of what a role that is not a superuser can open", async () => {
    // A managed service that keeps 3 slots for superusers and, on 16, 10 for its own roles.
    const query: Mock<PostgresQuery> = answering([
      { max_connections: "100", reserved_connections: "13", backends: "80" },
    ]);

    const counts: Awaited<ReturnType<typeof readPostgresConnectionCounts>> =
      await readPostgresConnectionCounts(query);

    expect(counts.usableConnections).toBe(87);
    expect((counts.backends! / counts.usableConnections!) * 100).toBeCloseTo(
      91.95,
      1,
    );

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toContain("'superuser_reserved_connections'");
    // From PostgreSQL 16; before, the setting is not there and counts as none.
    expect(sql).toContain(
      "COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)",
    );
  });

  test("leave at least one connection to share, however many are reserved", async () => {
    expect(
      await readPostgresConnectionCounts(
        answering([
          { max_connections: "5", reserved_connections: "8", backends: "2" },
        ]),
      ),
    ).toMatchObject({ usableConnections: 1 });
  });

  test("say what could not be read as null, never as none", async () => {
    expect(
      await readPostgresConnectionCounts(
        answering([
          { max_connections: null, reserved_connections: null, backends: "" },
        ]),
      ),
    ).toEqual({
      maxConnections: null,
      reservedConnections: 0,
      usableConnections: null,
      backends: null,
    });

    expect(await readPostgresConnectionCounts(answering(undefined))).toEqual({
      maxConnections: null,
      reservedConnections: 0,
      usableConnections: null,
      backends: null,
    });
  });

  test("throw what the query throws, for the caller to say why", async () => {
    await expect(
      readPostgresConnectionCounts(async (): Promise<unknown> => {
        throw new Error("permission denied for table pg_settings");
      }),
    ).rejects.toThrow("permission denied for table pg_settings");
  });
});

describe("PostgreSQL's wraparound", () => {
  test("is read by transaction ID and by multixact ID age", async () => {
    const query: Mock<PostgresQuery> = answering([
      { max_xid_age: "1000", max_mxid_age: "1610612736" },
    ]);

    expect(await readPostgresWraparoundAges(query)).toEqual({
      transactionIdAge: 1000,
      multiXactIdAge: 1610612736,
    });

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toBe(POSTGRES_WRAPAROUND_AGES_SQL);
    expect(sql).toContain("max(age(datfrozenxid))");
    expect(sql).toContain("max(mxid_age(datminmxid))");
  });

  test("an age that could not be read is null", async () => {
    expect(
      await readPostgresWraparoundAges(
        answering([{ max_xid_age: null, max_mxid_age: "x" }]),
      ),
    ).toEqual({ transactionIdAge: null, multiXactIdAge: null });
  });
});

/*
 * A query that answers the lock waits' statement with `waiters`, and the
 * sessions' with `sessions`, and keeps what it was asked.
 */
const lockWaitsAnswering: (
  waiters: Array<Record<string, unknown>>,
  sessions?: Array<Record<string, unknown>>,
) => Mock<PostgresQuery> = (
  waiters: Array<Record<string, unknown>>,
  sessions: Array<Record<string, unknown>> = [],
): Mock<PostgresQuery> => {
  return jest.fn<PostgresQuery>(async (sql: string): Promise<unknown> => {
    return sql === POSTGRES_LOCK_WAITERS_SQL ? waiters : sessions;
  });
};

const waiter: (
  pid: number,
  waitedSeconds: number,
  blockingPids: unknown,
  isAdvisory?: boolean,
) => Record<string, unknown> = (
  pid: number,
  waitedSeconds: number,
  blockingPids: unknown,
  isAdvisory: boolean = false,
): Record<string, unknown> => {
  return {
    pid: pid,
    is_advisory: isAdvisory,
    waited_seconds: waitedSeconds,
    blocking_pids: blockingPids,
  };
};

describe("PostgreSQL's lock waits (#12780)", () => {
  test("count only the waits for a lock that is not advisory and that have lasted, and name the session they wait for", async () => {
    const query: Mock<PostgresQuery> = lockWaitsAnswering(
      [
        // Five sessions blocked for a minute by an open transaction's row lock.
        waiter(201, 61, [101]),
        waiter(202, 62, [101]),
        waiter(203, 63, [101]),
        waiter(204, 64, [101]),
        waiter(205, 65, [101]),
        // A wait of a moment, gone on reload.
        waiter(206, 2, [101]),
        // Replicas waiting their turn while another migrates.
        waiter(301, 120, [401], true),
        waiter(302, 121, [401], true),
        waiter(303, 122, [401], true),
      ],
      [
        {
          pid: 101,
          user_name: "postgres",
          application_name: "psql",
          client_address: "10.0.0.5",
          state: "idle in transaction",
          transaction_seconds: 70.5,
          is_migration: false,
        },
        {
          pid: 401,
          user_name: "oneuptime",
          application_name: "oneuptime",
          client_address: "10.0.0.9",
          state: "active",
          transaction_seconds: 300,
          is_migration: true,
        },
      ],
    );

    expect(await readPostgresLockWaits(query)).toEqual({
      waitingLong: 5,
      waitingVeryLong: 0,
      longestWaitSeconds: 65,
      blocker: {
        pid: 101,
        user: "postgres",
        application: "psql",
        clientAddress: "10.0.0.5",
        state: "idle in transaction",
        transactionSeconds: 70.5,
        isMigration: false,
      },
      advisoryWaits: 3,
      advisoryHolder: {
        pid: 401,
        user: "oneuptime",
        application: "oneuptime",
        clientAddress: "10.0.0.9",
        state: "active",
        transactionSeconds: 300,
        isMigration: true,
      },
    });

    // The sessions are read once, both of them, by process ID.
    expect(query).toHaveBeenCalledTimes(2);
    expect(String(query.mock.calls[1]![0])).toBe(
      getPostgresSessionsSql([101, 401]),
    );
  });

  test("count a wait past 5 minutes apart", async () => {
    const waits: Awaited<ReturnType<typeof readPostgresLockWaits>> =
      await readPostgresLockWaits(
        lockWaitsAnswering([waiter(201, 400, [101]), waiter(202, 40, [101])]),
      );

    expect(waits.waitingLong).toBe(2);
    expect(waits.waitingVeryLong).toBe(1);
    expect(waits.longestWaitSeconds).toBe(400);
  });

  test("name the head of a chain, not a session that waits itself", async () => {
    // 203 waits for 202, 202 for 201's tuple lock, and 201 for 101's transaction.
    const query: Mock<PostgresQuery> = lockWaitsAnswering(
      [waiter(201, 90, [101]), waiter(202, 80, [201]), waiter(203, 70, [202])],
      [{ pid: 101, user_name: "postgres", is_migration: false }],
    );

    const waits: Awaited<ReturnType<typeof readPostgresLockWaits>> =
      await readPostgresLockWaits(query);

    expect(waits.waitingLong).toBe(3);
    expect(waits.blocker?.pid).toBe(101);
    expect(String(query.mock.calls[1]![0])).toBe(getPostgresSessionsSql([101]));
  });

  test("name a prepared transaction, which pg_blocking_pids says as pid 0, without a session to read", async () => {
    const query: Mock<PostgresQuery> = lockWaitsAnswering([
      waiter(201, 90, [0]),
    ]);

    const waits: Awaited<ReturnType<typeof readPostgresLockWaits>> =
      await readPostgresLockWaits(query);

    expect(waits.blocker).toEqual({
      pid: 0,
      user: null,
      application: null,
      clientAddress: null,
      state: null,
      transactionSeconds: null,
      isMigration: false,
    });
    expect(query).toHaveBeenCalledTimes(1);
  });

  test("name a session gone since by its process ID alone", async () => {
    const waits: Awaited<ReturnType<typeof readPostgresLockWaits>> =
      await readPostgresLockWaits(
        lockWaitsAnswering([waiter(201, 90, [101])], []),
      );

    expect(waits.blocker).toEqual({
      pid: 101,
      user: null,
      application: null,
      clientAddress: null,
      state: null,
      transactionSeconds: null,
      isMigration: false,
    });
  });

  test("name a hidden session by what PostgreSQL still says of it", async () => {
    const waits: Awaited<ReturnType<typeof readPostgresLockWaits>> =
      await readPostgresLockWaits(
        lockWaitsAnswering(
          // pg_blocking_pids's text form, where the driver does not parse int[].
          [waiter(201, 90, "{101}"), waiter(202, 90, "{102}")],
          [{ pid: 101, user_name: "postgres", state: null, is_migration: "f" }],
        ),
      );

    expect(waits.blocker).toEqual({
      pid: 101,
      user: "postgres",
      application: null,
      clientAddress: null,
      state: null,
      transactionSeconds: null,
      isMigration: false,
    });
  });

  test("with nothing waiting, ask once and name no one", async () => {
    const query: Mock<PostgresQuery> = lockWaitsAnswering([]);

    expect(await readPostgresLockWaits(query)).toEqual({
      waitingLong: 0,
      waitingVeryLong: 0,
      longestWaitSeconds: null,
      blocker: null,
      advisoryWaits: 0,
      advisoryHolder: null,
    });
    expect(query).toHaveBeenCalledTimes(1);
  });

  test("are read of OneUptime's database, by what is waited for, never by a query's text", () => {
    expect(POSTGRES_LOCK_WAITERS_SQL).toContain("a.wait_event_type = 'Lock'");
    expect(POSTGRES_LOCK_WAITERS_SQL).toContain(
      "a.datname = current_database()",
    );
    expect(POSTGRES_LOCK_WAITERS_SQL).toContain("pg_backend_pid()");
    expect(POSTGRES_LOCK_WAITERS_SQL).toContain("now() - a.state_change");
    expect(POSTGRES_LOCK_WAITERS_SQL).not.toContain("a.query");
    expect(getPostgresSessionsSql([101])).not.toContain("a.query");
  });

  test("tell a migration's session by the migrations' advisory locks, as pg_locks lists them", () => {
    expect(MIGRATION_ADVISORY_LOCK_IDS).toEqual([
      // DATA_MIGRATION_ADVISORY_LOCK_ID and STARTUP_MIGRATION_ADVISORY_LOCK_ID (App).
      "8029466109966647297",
      "8029466109966647298",
      SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
    ]);
    expect(getAdvisoryLockParts(SCHEMA_MIGRATION_ADVISORY_LOCK_ID)).toEqual({
      classId: SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID,
      objId: SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID,
    });
    expect(getAdvisoryLockParts("8029466109966647297")).toEqual({
      classId: 0x6f6e64e2,
      objId: 0x94998001,
    });
    // A negative key, as pg_locks lists it: unsigned.
    expect(getAdvisoryLockParts("-1")).toEqual({
      classId: 0xffffffff,
      objId: 0xffffffff,
    });
    expect(getPostgresSessionsSql([101])).toContain(
      "(l.classid::bigint, l.objid::bigint) IN ((1869505762, 2493087745), (1869505762, 2493087746), (1869505762, 2493087747))",
    );
  });
});

describe("What holds PostgreSQL's vacuum back (#12771)", () => {
  test("is read in one statement: the oldest transaction, the oldest snapshot, the oldest prepared transaction and the slot", async () => {
    const query: Mock<PostgresQuery> = answering([
      {
        kind: "transaction",
        pid: 4123,
        user_name: "postgres",
        application_name: "psql",
        client_address: "10.0.0.5",
        state: "idle in transaction",
        transaction_seconds: 3725.5,
        xmin_age: "812",
        name: null,
        is_migration: false,
      },
      {
        kind: "snapshot",
        pid: 4200,
        user_name: "reporting",
        application_name: "",
        client_address: null,
        state: null,
        transaction_seconds: null,
        xmin_age: 1_000_000,
        name: null,
        is_migration: "t",
      },
      {
        kind: "prepared",
        pid: null,
        user_name: "postgres",
        application_name: null,
        client_address: null,
        state: null,
        transaction_seconds: "7200",
        xmin_age: 20,
        name: " tx 42 ",
        is_migration: false,
      },
      {
        kind: "slot",
        pid: null,
        user_name: null,
        application_name: null,
        client_address: null,
        state: null,
        transaction_seconds: null,
        xmin_age: "150000000",
        name: "standby_1",
        is_migration: false,
      },
    ]);

    expect(await readPostgresVacuumHolders(query)).toEqual({
      oldestTransaction: {
        pid: 4123,
        user: "postgres",
        application: "psql",
        clientAddress: "10.0.0.5",
        state: "idle in transaction",
        transactionSeconds: 3725.5,
        xminAge: 812,
        isMigration: false,
      },
      // What a role without pg_read_all_stats is shown of another's session.
      oldestSnapshot: {
        pid: 4200,
        user: "reporting",
        application: null,
        clientAddress: null,
        state: null,
        transactionSeconds: null,
        xminAge: 1_000_000,
        isMigration: true,
      },
      // A gid as it is, which COMMIT PREPARED takes whole.
      oldestPrepared: { gid: " tx 42 ", preparedSeconds: 7200, xminAge: 20 },
      oldestSlot: { name: "standby_1", xminAge: 150_000_000 },
    });
    expect(query).toHaveBeenCalledTimes(1);
    expect(String(query.mock.calls[0]![0])).toBe(POSTGRES_VACUUM_HOLDERS_SQL);
  });

  test("with nothing open, nothing holds vacuum back", async () => {
    expect(await readPostgresVacuumHolders(answering([]))).toEqual({
      oldestTransaction: null,
      oldestSnapshot: null,
      oldestPrepared: null,
      oldestSlot: null,
    });
    // Rows it cannot read are left out.
    expect(
      await readPostgresVacuumHolders(
        answering([
          { kind: "transaction", pid: "x" },
          { kind: "prepared", name: "" },
          { kind: "slot", name: null },
          { kind: "other", pid: 1 },
          null,
        ]),
      ),
    ).toEqual({
      oldestTransaction: null,
      oldestSnapshot: null,
      oldestPrepared: null,
      oldestSlot: null,
    });
  });

  test("throws what the query throws, for the doctor to say it could not read it", async () => {
    await expect(
      readPostgresVacuumHolders(
        jest.fn<PostgresQuery>(async (): Promise<unknown> => {
          throw new Error("permission denied for view pg_prepared_xacts");
        }),
      ),
    ).rejects.toThrow("permission denied");
  });

  test("are read of OneUptime's database and the slots, never by a query's text, with pg_locks read once", () => {
    const sql: string = POSTGRES_VACUUM_HOLDERS_SQL;

    expect(sql).toContain("a.datname = current_database()");
    expect(sql).toContain("a.pid <> pg_backend_pid()");
    expect(sql).toContain("ORDER BY a.xact_start");
    expect(sql).toContain(
      "GREATEST(age(a.backend_xid), age(a.backend_xmin))::float8",
    );
    // Autovacuum's workers have a snapshot too, and no user.
    expect(sql).toContain("a.usesysid IS NOT NULL");
    expect(sql).toContain("FROM pg_prepared_xacts p");
    expect(sql).toContain("p.database = current_database()");
    expect(sql).toContain("FROM pg_replication_slots s");
    expect(sql).not.toContain("a.query");
    expect(sql.split("pg_locks").length - 1).toBe(1);
  });
});

describe("A PostgreSQL table vacuum has not cleaned (#12771)", () => {
  test("is the one with the most dead rows, named as SQL names it", async () => {
    const query: Mock<PostgresQuery> = answering([
      {
        table_name: 'public."MonitorProbe"',
        dead_rows: "5000000",
        live_rows: 1_000_000,
        vacuumed_seconds_ago: null,
      },
    ]);

    expect(await readPostgresBloatedTable(query)).toEqual({
      table: 'public."MonitorProbe"',
      deadRows: 5_000_000,
      liveRows: 1_000_000,
      vacuumedSecondsAgo: null,
    });
    expect(String(query.mock.calls[0]![0])).toBe(POSTGRES_BLOATED_TABLE_SQL);
  });

  test("is none when no table is past the lines", async () => {
    expect(await readPostgresBloatedTable(answering([]))).toBeNull();
    expect(
      await readPostgresBloatedTable(
        answering([{ table_name: null, dead_rows: 5_000_000 }]),
      ),
    ).toBeNull();
  });

  test("is read from PostgreSQL's statistics, past the lines, leaving a table vacuum is cleaning to it", () => {
    const sql: string = POSTGRES_BLOATED_TABLE_SQL;

    expect(sql).toContain("FROM pg_stat_user_tables s");
    expect(sql).toContain(`s.n_dead_tup > ${POSTGRES_BLOAT_DEAD_ROWS}`);
    expect(sql).toContain(
      `s.n_dead_tup > s.n_live_tup * ${POSTGRES_BLOAT_DEAD_SHARE}`,
    );
    expect(sql).toContain(
      `interval '${POSTGRES_BLOAT_NOT_VACUUMED_SECONDS} seconds'`,
    );
    expect(sql).toContain("'-infinity'::timestamptz");
    expect(sql).toContain("pg_stat_progress_vacuum");
    expect(sql).toContain(
      "quote_ident(s.schemaname) || '.' || quote_ident(s.relname)",
    );
    expect(sql).toContain("LIMIT 1");
  });
});

describe("What fills PostgreSQL's volume (#12766)", () => {
  test("every database OneUptime's role may connect to, in bytes", async () => {
    const query: Mock<PostgresQuery> = answering([{ bytes: "22548578304" }]);

    expect(await readPostgresDatabasesSize(query)).toBe(22548578304);
    expect(String(query.mock.calls[0]![0])).toBe(POSTGRES_DATABASES_SIZE_SQL);
    expect(POSTGRES_DATABASES_SIZE_SQL).toContain("pg_database_size(oid)");
    expect(POSTGRES_DATABASES_SIZE_SQL).toContain(
      "has_database_privilege(oid, 'CONNECT')",
    );
  });

  test("the WAL from pg_ls_waldir(), which throws for a role it refuses", async () => {
    expect(
      await readPostgresWalSize(answering([{ bytes: "1073741824" }])),
    ).toBe(1073741824);
    expect(POSTGRES_WAL_SIZE_SQL).toContain("pg_ls_waldir()");

    await expect(
      readPostgresWalSize(
        jest.fn<PostgresQuery>(async (): Promise<unknown> => {
          throw new Error("permission denied for function pg_ls_waldir");
        }),
      ),
    ).rejects.toThrow("pg_ls_waldir");
  });

  test("the slot nothing uses that keeps the most WAL, never one on a standby", async () => {
    expect(
      await readPostgresIdleSlot(
        answering([
          {
            slot_name: "old_standby",
            slot_type: "physical",
            retained_bytes: "2147483648",
          },
        ]),
      ),
    ).toEqual({
      name: "old_standby",
      type: "physical",
      retainedBytes: 2147483648,
    });
    expect(await readPostgresIdleSlot(answering([]))).toBeNull();
    expect(
      await readPostgresIdleSlot(
        answering([{ slot_name: "x", retained_bytes: null }]),
      ),
    ).toBeNull();

    expect(POSTGRES_IDLE_SLOT_SQL).toContain("WHERE NOT active");
    expect(POSTGRES_IDLE_SLOT_SQL).toContain(
      "CASE WHEN pg_is_in_recovery() THEN NULL",
    );
    expect(POSTGRES_IDLE_SLOT_SQL).toContain("ORDER BY retained_bytes DESC");
  });
});
