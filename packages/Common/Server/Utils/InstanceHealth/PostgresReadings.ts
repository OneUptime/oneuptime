import { SCHEMA_MIGRATION_ADVISORY_LOCK_ID } from "../../Infrastructure/Postgres/SchemaMigrationRunnerLock";
import {
  InstallationHealthPostgresBloatedTable,
  InstallationHealthPostgresLockWaits,
  InstallationHealthPostgresPreparedTransaction,
  InstallationHealthPostgresReplicationSlot,
  InstallationHealthPostgresSession,
  InstallationHealthPostgresTransactionHolder,
  InstallationHealthPostgresVacuumHolders,
  POSTGRES_BLOAT_DEAD_ROWS,
  POSTGRES_BLOAT_DEAD_SHARE,
  POSTGRES_BLOAT_NOT_VACUUMED_SECONDS,
  POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS,
  POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS,
} from "../../../Types/InstallationHealth/PostgresFindings";
import { InstallationHealthPostgresIdleSlot } from "../../../Types/InstallationHealth/PostgresDisk";

/*
 * WHAT ONEUPTIME READS OF ITS POSTGRESQL, READ ONE WAY EVERYWHERE (#12770).
 *
 * The doctor (/api/admin/health/doctor, AdminHealthProbes), Health >
 * Capacity (InstanceCapacity), the master admins' alerts (TellMasterAdmins)
 * and the Enterprise Edition's PostgreSQL check (ee PostgresHealth) each
 * read PostgreSQL's connections and transaction ID age. Each used to count
 * them its own way, and the edition with the overview counted better than
 * the doctor every edition relies on. They all ask these now, so they cannot
 * drift apart again. The doctor reads its lock waits here too (#12780),
 * and what holds vacuum back, with the table it has not cleaned (#12771),
 * and what fills PostgreSQL's volume (#12766).
 *
 * Each read takes the query to run its statement with: the app's pool, or a
 * connection of its own. It throws what the query throws, for its caller to
 * say why it could not read; a row that holds nothing usable reads as null.
 */

// Runs one statement, and answers its rows.
export type PostgresQuery = (sql: string) => Promise<unknown>;

type PostgresReadRow = Record<string, unknown>;

// A count PostgreSQL answered as a string (bigint) or a number; null otherwise.
export const toPostgresNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const parsed: number = Number(value);

  return Number.isFinite(parsed) ? parsed : null;
};

// The rows a query answered, whatever else it answered.
export const postgresRowsOf: (result: unknown) => Array<PostgresReadRow> = (
  result: unknown,
): Array<PostgresReadRow> => {
  if (!Array.isArray(result)) {
    return [];
  }

  return result.filter((row: unknown): row is PostgresReadRow => {
    return Boolean(row) && typeof row === "object" && !Array.isArray(row);
  });
};

// PostgreSQL's connections, as a role that is not a superuser meets them.
export interface PostgresConnectionCounts {
  // max_connections; null when it could not be read.
  maxConnections: number | null;
  /*
   * The slots only superusers may take (superuser_reserved_connections) and,
   * from PostgreSQL 16, those only pg_use_reserved_connections may
   * (reserved_connections).
   */
  reservedConnections: number;
  /*
   * What OneUptime's role can open: max_connections less the reserved
   * slots, and at least one. PostgreSQL refuses an ordinary client "too many
   * clients" once only the reserved slots are left, so a share of the raw
   * max_connections reads lower than it is, and on a managed service that
   * reserves more, reaches its limit while it looks well below it. Null
   * when max_connections could not be read.
   */
  usableConnections: number | null;
  /*
   * The backends connected to a database, every role's:
   * pg_stat_database.numbackends. pg_stat_activity masks the backend type
   * (and the state) of another role's backends from a role without
   * pg_read_all_stats, so a count by backend type left out the replication,
   * monitoring and admin connections of a managed service, without an
   * error. numbackends is never masked.
   */
  backends: number | null;
}

export const POSTGRES_CONNECTION_COUNTS_SQL: string = `SELECT
  (SELECT setting::int FROM pg_settings WHERE name = 'max_connections') AS max_connections,
  COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
    + COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)
    AS reserved_connections,
  (SELECT COALESCE(sum(numbackends), 0) FROM pg_stat_database) AS backends`;

export async function readPostgresConnectionCounts(
  query: PostgresQuery,
): Promise<PostgresConnectionCounts> {
  const row: PostgresReadRow | undefined = postgresRowsOf(
    await query(POSTGRES_CONNECTION_COUNTS_SQL),
  )[0];

  const maxConnections: number | null = toPostgresNumber(
    row?.["max_connections"],
  );
  const reservedConnections: number = Math.max(
    0,
    toPostgresNumber(row?.["reserved_connections"]) ?? 0,
  );

  return {
    maxConnections: maxConnections,
    reservedConnections: reservedConnections,
    usableConnections:
      maxConnections === null
        ? null
        : Math.max(1, maxConnections - reservedConnections),
    backends: toPostgresNumber(row?.["backends"]),
  };
}

/*
 * How close PostgreSQL is to wraparound, by both of its counters. Multixact
 * IDs - taken by row locks several transactions share, as the FOR KEY SHARE
 * locks of a foreign key on a busy parent row are - wrap around as
 * transaction IDs do, and PostgreSQL stops taking writes for either. A
 * workload heavy in foreign keys can use them up while transaction ID age
 * looks fine.
 */
export interface PostgresWraparoundAges {
  // The largest age(datfrozenxid) of any database; null when unread.
  transactionIdAge: number | null;
  // The largest mxid_age(datminmxid) of any database; null when unread.
  multiXactIdAge: number | null;
}

export const POSTGRES_WRAPAROUND_AGES_SQL: string = `SELECT
  max(age(datfrozenxid)) AS max_xid_age,
  max(mxid_age(datminmxid)) AS max_mxid_age
FROM pg_database`;

export async function readPostgresWraparoundAges(
  query: PostgresQuery,
): Promise<PostgresWraparoundAges> {
  const row: PostgresReadRow | undefined = postgresRowsOf(
    await query(POSTGRES_WRAPAROUND_AGES_SQL),
  )[0];

  return {
    transactionIdAge: toPostgresNumber(row?.["max_xid_age"]),
    multiXactIdAge: toPostgresNumber(row?.["max_mxid_age"]),
  };
}

/*
 * The session advisory locks OneUptime's migrations take their turns
 * under: the data migrations' (DATA_MIGRATION_ADVISORY_LOCK_ID), the
 * startup migrations' (STARTUP_MIGRATION_ADVISORY_LOCK_ID) and the schema
 * migrations' (SCHEMA_MIGRATION_ADVISORY_LOCK_ID). A session that holds one
 * is running a migration (#12780).
 */
export const MIGRATION_ADVISORY_LOCK_IDS: ReadonlyArray<string> = [
  "8029466109966647297",
  "8029466109966647298",
  SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
];

const TWO_TO_THE_32: bigint = BigInt(4294967296);

/*
 * How pg_locks lists an advisory lock on a bigint key: its high 32 bits as
 * classid and its low 32 bits as objid (with objsubid 1), both unsigned.
 */
export const getAdvisoryLockParts: (lockId: string) => {
  classId: number;
  objId: number;
} = (lockId: string): { classId: number; objId: number } => {
  const signed: bigint = BigInt(lockId);
  const key: bigint =
    signed < BigInt(0) ? signed + TWO_TO_THE_32 * TWO_TO_THE_32 : signed;

  return {
    classId: Number(key / TWO_TO_THE_32),
    objId: Number(key % TWO_TO_THE_32),
  };
};

const MIGRATION_ADVISORY_LOCKS_SQL: string = MIGRATION_ADVISORY_LOCK_IDS.map(
  (lockId: string): string => {
    const parts: { classId: number; objId: number } =
      getAdvisoryLockParts(lockId);

    return `(${parts.classId}, ${parts.objId})`;
  },
).join(", ");

/*
 * A session as a finding names it, from pg_stat_activity `a`: never its
 * query, which may hold data. Another role's state, transaction and
 * address are hidden from a role without pg_read_all_stats, and read null.
 */
const POSTGRES_SESSION_FIELDS_SQL: string = `a.pid,
  a.usename::text AS user_name,
  a.application_name,
  host(a.client_addr) AS client_address,
  a.state,
  EXTRACT(EPOCH FROM (now() - a.xact_start))::float8 AS transaction_seconds`;

// The sessions that hold one of the migrations' advisory locks: pg_locks is read once.
const POSTGRES_MIGRATING_PIDS_SQL: string = `SELECT l.pid FROM pg_locks l
    WHERE l.granted
      AND l.locktype = 'advisory'
      AND l.objsubid = 1
      AND (l.classid::bigint, l.objid::bigint) IN (${MIGRATION_ADVISORY_LOCKS_SQL})`;

const POSTGRES_SESSION_COLUMNS_SQL: string = `${POSTGRES_SESSION_FIELDS_SQL},
  COALESCE(a.pid IN (
    ${POSTGRES_MIGRATING_PIDS_SQL}
  ), false) AS is_migration`;

// At most this many lock waits are read: more says enough.
export const POSTGRES_LOCK_WAITERS_READ: number = 1000;

/*
 * Every backend of OneUptime's database that waits for a lock now, how
 * long it has (since its state last changed, as its statement began), and
 * the sessions it waits for. pg_blocking_pids is asked only of those that
 * wait.
 */
export const POSTGRES_LOCK_WAITERS_SQL: string = `SELECT
  a.pid,
  a.wait_event = 'advisory' AS is_advisory,
  EXTRACT(EPOCH FROM (now() - a.state_change))::float8 AS waited_seconds,
  pg_blocking_pids(a.pid) AS blocking_pids
FROM pg_stat_activity a
WHERE a.wait_event_type = 'Lock'
  AND a.datname = current_database()
  AND a.pid <> pg_backend_pid()
ORDER BY a.state_change
LIMIT ${POSTGRES_LOCK_WAITERS_READ}`;

// The sessions of these process IDs, as findings name them.
export const getPostgresSessionsSql: (pids: Array<number>) => string = (
  pids: Array<number>,
): string => {
  return `SELECT ${POSTGRES_SESSION_COLUMNS_SQL}
FROM pg_stat_activity a
WHERE a.pid IN (${pids.join(", ")})`;
};

// A process ID PostgreSQL answered: a whole number, 0 for a prepared transaction.
const toPid: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const pid: number | null = toPostgresNumber(value);

  return pid !== null && Number.isInteger(pid) && pid >= 0 ? pid : null;
};

// pg_blocking_pids's int[]: an array from node-postgres, its text form otherwise.
const toPids: (value: unknown) => Array<number> = (
  value: unknown,
): Array<number> => {
  const items: Array<unknown> = Array.isArray(value)
    ? value
    : typeof value === "string"
      ? value.replace(/[{}\s]/g, "").split(",")
      : [];

  return items.map(toPid).filter((pid: number | null): pid is number => {
    return pid !== null;
  });
};

const toText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value.trim() : null;
};

const toSession: (
  row: PostgresReadRow,
) => InstallationHealthPostgresSession | null = (
  row: PostgresReadRow,
): InstallationHealthPostgresSession | null => {
  const pid: number | null = toPid(row["pid"]);

  if (pid === null) {
    return null;
  }

  return {
    pid: pid,
    user: toText(row["user_name"]),
    application: toText(row["application_name"]),
    clientAddress: toText(row["client_address"]),
    state: toText(row["state"]),
    transactionSeconds: toPostgresNumber(row["transaction_seconds"]),
    isMigration: row["is_migration"] === true || row["is_migration"] === "t",
  };
};

interface PostgresLockWaiter {
  pid: number;
  isAdvisory: boolean;
  waitedSeconds: number;
  blockingPids: Array<number>;
}

/*
 * The sessions at the head of the chains a waiter is in: one it waits for
 * that does not wait itself. A session ahead in the chain that waits too
 * would not let go if it were ended, so it is not the one to name.
 */
const getHeadsOf: (
  waiter: PostgresLockWaiter,
  waiters: Map<number, PostgresLockWaiter>,
) => Set<number> = (
  waiter: PostgresLockWaiter,
  waiters: Map<number, PostgresLockWaiter>,
): Set<number> => {
  const heads: Set<number> = new Set<number>();
  const seen: Set<number> = new Set<number>([waiter.pid]);
  const next: Array<number> = [...waiter.blockingPids];

  while (next.length > 0) {
    const pid: number = next.shift()!;

    if (seen.has(pid)) {
      continue;
    }

    seen.add(pid);

    const ahead: PostgresLockWaiter | undefined = waiters.get(pid);

    if (ahead && ahead.blockingPids.length > 0) {
      next.push(...ahead.blockingPids);
    } else {
      heads.add(pid);
    }
  }

  return heads;
};

// The head most of these waiters wait behind; null when none was named.
const getMostWaitedFor: (
  waiting: Array<PostgresLockWaiter>,
  waiters: Map<number, PostgresLockWaiter>,
) => number | null = (
  waiting: Array<PostgresLockWaiter>,
  waiters: Map<number, PostgresLockWaiter>,
): number | null => {
  const counts: Map<number, number> = new Map<number, number>();

  for (const waiter of waiting) {
    for (const head of getHeadsOf(waiter, waiters)) {
      counts.set(head, (counts.get(head) || 0) + 1);
    }
  }

  let most: number | null = null;

  for (const [pid, count] of counts) {
    if (most === null || count > counts.get(most)!) {
      most = pid;
    }
  }

  return most;
};

/*
 * PostgreSQL's lock waits, judged as #12780 asks: only a wait on a lock
 * that is not advisory, and that has lasted, counts - with the session it
 * waits for, named. A wait on an advisory lock is OneUptime's own, on
 * purpose (ProjectLimitLock's writes one after another, a replica waiting
 * while another migrates), and is only counted apart.
 */
export async function readPostgresLockWaits(
  query: PostgresQuery,
): Promise<InstallationHealthPostgresLockWaits> {
  const waiters: Map<number, PostgresLockWaiter> = new Map<
    number,
    PostgresLockWaiter
  >();

  for (const row of postgresRowsOf(await query(POSTGRES_LOCK_WAITERS_SQL))) {
    const pid: number | null = toPid(row["pid"]);

    if (pid === null) {
      continue;
    }

    waiters.set(pid, {
      pid: pid,
      isAdvisory: row["is_advisory"] === true || row["is_advisory"] === "t",
      waitedSeconds: Math.max(0, toPostgresNumber(row["waited_seconds"]) ?? 0),
      blockingPids: toPids(row["blocking_pids"]),
    });
  }

  const counted: Array<PostgresLockWaiter> = [...waiters.values()].filter(
    (waiter: PostgresLockWaiter): boolean => {
      return (
        !waiter.isAdvisory &&
        waiter.waitedSeconds > POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS
      );
    },
  );
  const advisory: Array<PostgresLockWaiter> = [...waiters.values()].filter(
    (waiter: PostgresLockWaiter): boolean => {
      return waiter.isAdvisory;
    },
  );

  const blockerPid: number | null = getMostWaitedFor(counted, waiters);
  const advisoryHolderPid: number | null = getMostWaitedFor(advisory, waiters);

  // A prepared transaction (pid 0) has no session to read.
  const pids: Array<number> = [
    ...new Set(
      [blockerPid, advisoryHolderPid].filter(
        (pid: number | null): pid is number => {
          return pid !== null && pid > 0;
        },
      ),
    ),
  ];

  const sessions: Map<number, InstallationHealthPostgresSession> = new Map<
    number,
    InstallationHealthPostgresSession
  >();

  if (pids.length > 0) {
    for (const row of postgresRowsOf(
      await query(getPostgresSessionsSql(pids)),
    )) {
      const session: InstallationHealthPostgresSession | null = toSession(row);

      if (session) {
        sessions.set(session.pid, session);
      }
    }
  }

  // A session gone since, or hidden: named by its process ID alone.
  const sessionOf: (
    pid: number | null,
  ) => InstallationHealthPostgresSession | null = (
    pid: number | null,
  ): InstallationHealthPostgresSession | null => {
    if (pid === null) {
      return null;
    }

    return (
      sessions.get(pid) || {
        pid: pid,
        user: null,
        application: null,
        clientAddress: null,
        state: null,
        transactionSeconds: null,
        isMigration: false,
      }
    );
  };

  return {
    waitingLong: counted.length,
    waitingVeryLong: counted.filter((waiter: PostgresLockWaiter): boolean => {
      return waiter.waitedSeconds > POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS;
    }).length,
    longestWaitSeconds:
      counted.length > 0
        ? Math.max(
            ...counted.map((waiter: PostgresLockWaiter): number => {
              return waiter.waitedSeconds;
            }),
          )
        : null,
    blocker: sessionOf(blockerPid),
    advisoryWaits: advisory.length,
    advisoryHolder: sessionOf(advisoryHolderPid),
  };
}

/*
 * How many transaction IDs a session holds vacuum back by: the age of its
 * transaction ID (a transaction that wrote, or asked for one) or of its
 * snapshot, whichever is older. Both are shown to every role.
 */
const POSTGRES_SESSION_XMIN_AGE_SQL: string =
  "GREATEST(age(a.backend_xid), age(a.backend_xmin))::float8";

/*
 * What holds back the rows vacuum may remove in OneUptime's database
 * (#12771), in one statement:
 *   - the client session whose transaction has been open longest;
 *   - the client session holding vacuum back by the most transaction IDs:
 *     the same one, mostly, unless the other's start is hidden from
 *     OneUptime's role, or it has only read;
 *   - the prepared transaction open longest;
 *   - the replication slot holding vacuum back most.
 * Only OneUptime's database's sessions and prepared transactions hold back
 * its tables; a slot holds back every database's. Each part is one row at
 * most, and pg_locks is read once, for those rows' migration locks.
 */
export const POSTGRES_VACUUM_HOLDERS_SQL: string = `SELECT
  h.kind,
  h.pid,
  h.user_name,
  h.application_name,
  h.client_address,
  h.state,
  h.transaction_seconds,
  h.xmin_age,
  h.name,
  COALESCE(h.pid IN (
    ${POSTGRES_MIGRATING_PIDS_SQL}
  ), false) AS is_migration
FROM (
  (SELECT 'transaction' AS kind,
    ${POSTGRES_SESSION_FIELDS_SQL},
    ${POSTGRES_SESSION_XMIN_AGE_SQL} AS xmin_age,
    NULL::text AS name
  FROM pg_stat_activity a
  WHERE a.datname = current_database()
    AND a.pid <> pg_backend_pid()
    AND a.backend_type = 'client backend'
    AND a.xact_start IS NOT NULL
  ORDER BY a.xact_start
  LIMIT 1)
  UNION ALL
  (SELECT 'snapshot',
    ${POSTGRES_SESSION_FIELDS_SQL},
    ${POSTGRES_SESSION_XMIN_AGE_SQL},
    NULL::text
  FROM pg_stat_activity a
  WHERE a.datname = current_database()
    AND a.pid <> pg_backend_pid()
    AND a.usesysid IS NOT NULL
    AND (a.backend_type IS NULL OR a.backend_type = 'client backend')
    AND (a.backend_xid IS NOT NULL OR a.backend_xmin IS NOT NULL)
  ORDER BY ${POSTGRES_SESSION_XMIN_AGE_SQL} DESC
  LIMIT 1)
  UNION ALL
  (SELECT 'prepared',
    NULL::int,
    p.owner::text,
    NULL::text,
    NULL::text,
    NULL::text,
    EXTRACT(EPOCH FROM (now() - p.prepared))::float8,
    age(p.transaction)::float8,
    p.gid
  FROM pg_prepared_xacts p
  WHERE p.database = current_database()
  ORDER BY p.prepared
  LIMIT 1)
  UNION ALL
  (SELECT 'slot',
    NULL::int,
    NULL::text,
    NULL::text,
    NULL::text,
    NULL::text,
    NULL::float8,
    GREATEST(age(s.xmin), age(s.catalog_xmin))::float8,
    s.slot_name::text
  FROM pg_replication_slots s
  WHERE s.xmin IS NOT NULL OR s.catalog_xmin IS NOT NULL
  ORDER BY GREATEST(age(s.xmin), age(s.catalog_xmin)) DESC
  LIMIT 1)
) h`;

const toTransactionHolder: (
  row: PostgresReadRow,
) => InstallationHealthPostgresTransactionHolder | null = (
  row: PostgresReadRow,
): InstallationHealthPostgresTransactionHolder | null => {
  const session: InstallationHealthPostgresSession | null = toSession(row);

  if (!session) {
    return null;
  }

  return { ...session, xminAge: toPostgresNumber(row["xmin_age"]) };
};

// A prepared transaction's gid, as it is: COMMIT PREPARED needs it whole.
const toPreparedTransaction: (
  row: PostgresReadRow,
) => InstallationHealthPostgresPreparedTransaction | null = (
  row: PostgresReadRow,
): InstallationHealthPostgresPreparedTransaction | null => {
  const gid: unknown = row["name"];

  if (typeof gid !== "string" || !gid) {
    return null;
  }

  return {
    gid: gid,
    preparedSeconds: toPostgresNumber(row["transaction_seconds"]),
    xminAge: toPostgresNumber(row["xmin_age"]),
  };
};

const toReplicationSlot: (
  row: PostgresReadRow,
) => InstallationHealthPostgresReplicationSlot | null = (
  row: PostgresReadRow,
): InstallationHealthPostgresReplicationSlot | null => {
  const name: string | null = toText(row["name"]);

  if (!name) {
    return null;
  }

  return { name: name, xminAge: toPostgresNumber(row["xmin_age"]) };
};

export async function readPostgresVacuumHolders(
  query: PostgresQuery,
): Promise<InstallationHealthPostgresVacuumHolders> {
  const holders: InstallationHealthPostgresVacuumHolders = {
    oldestTransaction: null,
    oldestSnapshot: null,
    oldestPrepared: null,
    oldestSlot: null,
  };

  for (const row of postgresRowsOf(await query(POSTGRES_VACUUM_HOLDERS_SQL))) {
    const kind: string | null = toText(row["kind"]);

    if (kind === "transaction") {
      holders.oldestTransaction = toTransactionHolder(row);
    } else if (kind === "snapshot") {
      holders.oldestSnapshot = toTransactionHolder(row);
    } else if (kind === "prepared") {
      holders.oldestPrepared = toPreparedTransaction(row);
    } else if (kind === "slot") {
      holders.oldestSlot = toReplicationSlot(row);
    }
  }

  return holders;
}

/*
 * The table of OneUptime's database with the most dead rows that vacuum
 * has not cleaned (#12771): more than POSTGRES_BLOAT_DEAD_ROWS, over
 * POSTGRES_BLOAT_DEAD_SHARE of its live rows, and no vacuum, by hand or
 * autovacuum, for POSTGRES_BLOAT_NOT_VACUUMED_SECONDS - or none PostgreSQL
 * has a record of. A table vacuum is cleaning now is left to it. Read from
 * the statistics PostgreSQL keeps, not from the tables.
 */
export const POSTGRES_BLOATED_TABLE_SQL: string = `SELECT
  quote_ident(s.schemaname) || '.' || quote_ident(s.relname) AS table_name,
  s.n_dead_tup::float8 AS dead_rows,
  s.n_live_tup::float8 AS live_rows,
  EXTRACT(EPOCH FROM (now() - GREATEST(s.last_vacuum, s.last_autovacuum)))::float8 AS vacuumed_seconds_ago
FROM pg_stat_user_tables s
WHERE s.n_dead_tup > ${POSTGRES_BLOAT_DEAD_ROWS}
  AND s.n_dead_tup > s.n_live_tup * ${POSTGRES_BLOAT_DEAD_SHARE}
  AND COALESCE(GREATEST(s.last_vacuum, s.last_autovacuum), '-infinity'::timestamptz)
    < now() - interval '${POSTGRES_BLOAT_NOT_VACUUMED_SECONDS} seconds'
  AND NOT EXISTS (
    SELECT 1 FROM pg_stat_progress_vacuum v WHERE v.relid = s.relid
  )
ORDER BY s.n_dead_tup DESC
LIMIT 1`;

export async function readPostgresBloatedTable(
  query: PostgresQuery,
): Promise<InstallationHealthPostgresBloatedTable | null> {
  const row: PostgresReadRow | undefined = postgresRowsOf(
    await query(POSTGRES_BLOATED_TABLE_SQL),
  )[0];

  if (!row) {
    return null;
  }

  const table: string | null = toText(row["table_name"]);
  const deadRows: number | null = toPostgresNumber(row["dead_rows"]);

  if (!table || deadRows === null) {
    return null;
  }

  return {
    table: table,
    deadRows: deadRows,
    liveRows: toPostgresNumber(row["live_rows"]) ?? 0,
    vacuumedSecondsAgo: toPostgresNumber(row["vacuumed_seconds_ago"]),
  };
}

/*
 * What fills PostgreSQL's volume (#12766): its databases, the WAL it keeps,
 * and the replication slot nothing uses that keeps the most of it. One
 * statement each, as each needs a privilege of its own: a database's size
 * CONNECT on it, the WAL directory pg_monitor or a superuser - a role
 * without it leaves the WAL unread, and the doctor says so (#12759) - and
 * the slots none.
 */
export const POSTGRES_DATABASES_SIZE_SQL: string = `SELECT
  COALESCE(sum(pg_database_size(oid)), 0)::bigint AS bytes
FROM pg_database
WHERE has_database_privilege(oid, 'CONNECT')`;

export const POSTGRES_WAL_SIZE_SQL: string = `SELECT
  COALESCE(sum(size), 0)::bigint AS bytes
FROM pg_ls_waldir()`;

/*
 * A slot nothing uses keeps every WAL segment from its restart_lsn on, for
 * a standby or a tool that may never come back. A standby has no WAL
 * position of its own to measure from: on one, no slot is read.
 */
export const POSTGRES_IDLE_SLOT_SQL: string = `SELECT slot_name, slot_type, retained_bytes
FROM (
  SELECT
    slot_name,
    slot_type,
    CASE WHEN pg_is_in_recovery() THEN NULL
         ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) END::bigint AS retained_bytes
  FROM pg_replication_slots
  WHERE NOT active
    AND restart_lsn IS NOT NULL
) slots
WHERE retained_bytes > 0
ORDER BY retained_bytes DESC
LIMIT 1`;

// Every database's size OneUptime's role may connect to, in bytes.
export async function readPostgresDatabasesSize(
  query: PostgresQuery,
): Promise<number | null> {
  return toPostgresNumber(
    postgresRowsOf(await query(POSTGRES_DATABASES_SIZE_SQL))[0]?.["bytes"],
  );
}

// The WAL PostgreSQL keeps, in bytes: throws for a role pg_ls_waldir() refuses.
export async function readPostgresWalSize(
  query: PostgresQuery,
): Promise<number | null> {
  return toPostgresNumber(
    postgresRowsOf(await query(POSTGRES_WAL_SIZE_SQL))[0]?.["bytes"],
  );
}

// The replication slot nothing uses that keeps the most WAL; null when none keeps any.
export async function readPostgresIdleSlot(
  query: PostgresQuery,
): Promise<InstallationHealthPostgresIdleSlot | null> {
  const row: PostgresReadRow | undefined = postgresRowsOf(
    await query(POSTGRES_IDLE_SLOT_SQL),
  )[0];
  const name: string | null = toText(row?.["slot_name"]);
  const retainedBytes: number | null = toPostgresNumber(
    row?.["retained_bytes"],
  );

  if (!name || retainedBytes === null || retainedBytes <= 0) {
    return null;
  }

  return {
    name: name,
    type: toText(row?.["slot_type"]) || "physical",
    retainedBytes: retainedBytes,
  };
}
