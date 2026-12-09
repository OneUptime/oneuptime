import { DatabaseName, DatabaseUsername } from "../../EnvironmentConfig";
import PostgresAdminConnection, {
  PostgresAdminClient,
  PostgresRow,
} from "../../Infrastructure/Postgres/PostgresAdminConnection";
import logger from "../Logger";
import {
  InstanceCapacityPgBouncerReading,
  isPostgresBehindPgBouncer,
  PGBOUNCER_READ_INTERVAL_MS,
} from "../../../Types/InstanceCapacity/PgBouncerPools";

/*
 * PGBOUNCER'S POOLS, AS PGBOUNCER ITSELF SAYS (#12913, Types/InstanceCapacity/
 * PgBouncerPools).
 *
 * Behind PgBouncer, how many clients wait for a connection to PostgreSQL,
 * and for how long, is the limit that binds, and only PgBouncer knows it:
 * SHOW POOLS on its console (the "pgbouncer" database), read twice, a
 * second apart, and SHOW DATABASES for the size of its pool. OneUptime's own
 * database user may read them: it is one of PgBouncer's stats_users in the
 * Helm chart and in docker-compose.scale.yml. The console speaks only the
 * simple query protocol, which a statement without parameters uses.
 *
 * One connection of its own, at the address the app reaches PostgreSQL at
 * (PostgresAdminConnection's app target): with more than one PgBouncer
 * behind a Service, the one it lands on, whose pool is like the others'.
 */

// PgBouncer's console, where SHOW POOLS is asked.
export const PGBOUNCER_CONSOLE_DATABASE: string = "pgbouncer";

// What the reads call themselves in PgBouncer's and PostgreSQL's lists.
export const PGBOUNCER_READ_APPLICATION_NAME: string = "oneuptime-capacity";

// A console that does not answer a statement within this is not waited for.
const STATEMENT_TIMEOUT_IN_MS: number = 5 * 1000;

// One read of SHOW POOLS: its clients waiting, and OneUptime's pool.
export interface PgBouncerPoolsRead {
  clientsWaiting: number;
  maxWaitMs: number;
  // The connections to PostgreSQL OneUptime's pool holds; null when it has none yet.
  serverConnections: number | null;
}

const toCount: (value: unknown) => number = (value: unknown): number => {
  const count: number =
    typeof value === "number"
      ? value
      : typeof value === "string" && value.trim() !== ""
        ? Number(value)
        : Number.NaN;

  return Number.isFinite(count) && count > 0 ? count : 0;
};

const isOneUptimePool: (row: PostgresRow) => boolean = (
  row: PostgresRow,
): boolean => {
  return (
    String(row["database"]) === DatabaseName &&
    String(row["user"]) === DatabaseUsername
  );
};

/*
 * A read of SHOW POOLS: the clients waiting in every pool but the console's
 * own, the longest any of them has waited (maxwait, in seconds, and
 * maxwait_us, its microseconds), and the connections to PostgreSQL that
 * OneUptime's pool - its database and user - holds, in any state.
 */
export function readPgBouncerPools(
  rows: Array<PostgresRow>,
): PgBouncerPoolsRead {
  let clientsWaiting: number = 0;
  let maxWaitMs: number = 0;
  let serverConnections: number | null = null;

  for (const row of rows) {
    if (String(row["database"]) === PGBOUNCER_CONSOLE_DATABASE) {
      continue;
    }

    clientsWaiting += toCount(row["cl_waiting"]);
    maxWaitMs = Math.max(
      maxWaitMs,
      toCount(row["maxwait"]) * 1000 + toCount(row["maxwait_us"]) / 1000,
    );

    if (isOneUptimePool(row)) {
      serverConnections =
        (serverConnections || 0) +
        toCount(row["sv_active"]) +
        toCount(row["sv_idle"]) +
        toCount(row["sv_used"]) +
        toCount(row["sv_tested"]) +
        toCount(row["sv_login"]);
    }
  }

  return {
    clientsWaiting: clientsWaiting,
    maxWaitMs: maxWaitMs,
    serverConnections: serverConnections,
  };
}

/*
 * How many connections to PostgreSQL OneUptime's pool may open, from SHOW
 * DATABASES: its pool_size, capped by its max_connections (PgBouncer's
 * max_db_connections, 0 for none). Null when its database is not listed.
 */
export function readPgBouncerPoolSize(rows: Array<PostgresRow>): number | null {
  const row: PostgresRow | undefined = rows.find(
    (candidate: PostgresRow): boolean => {
      return String(candidate["name"]) === DatabaseName;
    },
  );

  if (!row) {
    return null;
  }

  const poolSize: number = toCount(row["pool_size"]);
  const maxConnections: number = toCount(row["max_connections"]);

  if (poolSize <= 0) {
    return maxConnections > 0 ? maxConnections : null;
  }

  return maxConnections > 0 ? Math.min(poolSize, maxConnections) : poolSize;
}

const wait: (ms: number) => Promise<void> = (ms: number): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
};

/*
 * PgBouncer's pools, read twice a second apart. Undefined when OneUptime
 * does not reach PostgreSQL through PgBouncer; null when PgBouncer could
 * not be read.
 */
export async function readPgBouncerPoolsReading(
  data: {
    env?: Record<string, string | undefined> | undefined;
    pause?: ((ms: number) => Promise<void>) | undefined;
  } = {},
): Promise<InstanceCapacityPgBouncerReading | null | undefined> {
  if (!isPostgresBehindPgBouncer(data.env || process.env)) {
    return undefined;
  }

  const pause: (ms: number) => Promise<void> = data.pause || wait;

  try {
    return await PostgresAdminConnection.withClient(
      PostgresAdminConnection.getAppTarget(PGBOUNCER_CONSOLE_DATABASE),
      async (
        client: PostgresAdminClient,
      ): Promise<InstanceCapacityPgBouncerReading> => {
        const first: PgBouncerPoolsRead = readPgBouncerPools(
          await client.query("SHOW POOLS"),
        );

        await pause(PGBOUNCER_READ_INTERVAL_MS);

        const second: PgBouncerPoolsRead = readPgBouncerPools(
          await client.query("SHOW POOLS"),
        );
        const poolSize: number | null = readPgBouncerPoolSize(
          await client.query("SHOW DATABASES"),
        );

        return {
          clientsWaiting: [first.clientsWaiting, second.clientsWaiting],
          maxWaitMs: Math.max(first.maxWaitMs, second.maxWaitMs),
          serverConnections: second.serverConnections,
          poolSize: poolSize,
        };
      },
      {
        applicationName: PGBOUNCER_READ_APPLICATION_NAME,
        queryTimeoutInMs: STATEMENT_TIMEOUT_IN_MS,
      },
    );
  } catch (err) {
    logger.warn("InstanceCapacity: could not read PgBouncer's pools.");
    logger.warn(err);
    return null;
  }
}
