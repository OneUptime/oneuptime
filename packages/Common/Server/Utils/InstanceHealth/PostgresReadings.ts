/*
 * WHAT ONEUPTIME READS OF ITS POSTGRESQL, READ ONE WAY EVERYWHERE (#12770).
 *
 * The doctor (/api/admin/health/doctor, AdminHealthProbes), Health >
 * Capacity (InstanceCapacity), the master admins' alerts (TellMasterAdmins)
 * and the Enterprise Edition's PostgreSQL check (ee PostgresHealth) each
 * read PostgreSQL's connections and transaction ID age. Each used to count
 * them its own way, and the edition with the overview counted better than
 * the doctor every edition relies on. They all ask these now, so they cannot
 * drift apart again.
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
