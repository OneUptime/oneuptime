import { translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { InstallKindWords } from "../InstallationHealth/InstallKindWords";

/*
 * POSTGRESQL'S CONNECTIONS BEHIND PGBOUNCER (#12913).
 *
 * Behind PgBouncer - the Helm chart's pgbouncer.enabled or a scale profile
 * that turns it on, or the pgbouncer profile of docker-compose.scale.yml -
 * PostgreSQL sees only the server connections PgBouncer opens: on each
 * PgBouncer, at most its pool's size for the one database and user OneUptime
 * connects with. Once they are all in use, statements wait inside PgBouncer
 * and, after its query_wait_timeout (30 seconds by default), are refused,
 * while PostgreSQL's own count stays where the pools hold it - 40% to 75% of
 * max_connections on the stock profiles - and never reads as near its limit.
 *
 * So behind PgBouncer, Health > Capacity reads PgBouncer's own figures (SHOW
 * POOLS, which OneUptime's database user may read: it is one of PgBouncer's
 * stats_users on both installs), twice, a second apart: near the limit once
 * a client has waited a second for a connection, or clients wait at both
 * reads; healthy again once none waits. Pools that are full with no client
 * waiting are healthy: that is what a pool is for. Its advice is PgBouncer's
 * pool size together with PostgreSQL's max_connections - never to turn
 * PgBouncer on - and OneUptime Health's PostgreSQL connections finding keeps
 * only its line of something to fix, with a fix of its own.
 *
 * How OneUptime knows: the chart sets DATABASE_POOLER=pgbouncer on every
 * service it points at PgBouncer; on Docker Compose, DATABASE_HOST=pgbouncer
 * is how the app is pointed at it.
 *
 * Pure, with no Node or browser APIs: the environment is handed in.
 */

export const DATABASE_POOLER_ENVIRONMENT_KEY: string = "DATABASE_POOLER";
export const PGBOUNCER_POOLER: string = "pgbouncer";

// Whether OneUptime reaches PostgreSQL through PgBouncer.
export const isPostgresBehindPgBouncer: (
  env: Record<string, string | undefined>,
) => boolean = (env: Record<string, string | undefined>): boolean => {
  const pooler: string = (env[DATABASE_POOLER_ENVIRONMENT_KEY] || "")
    .trim()
    .toLowerCase();

  if (pooler) {
    return pooler === PGBOUNCER_POOLER;
  }

  return (env["DATABASE_HOST"] || "").trim().toLowerCase() === PGBOUNCER_POOLER;
};

/*
 * Near the limit once a client has waited a second for a connection, and
 * critical once one has waited ten: a third of the way to the 30 seconds
 * after which PgBouncer refuses a statement by default.
 */
export const PGBOUNCER_WAIT_NEAR_LIMIT_MS: number = 1000;
export const PGBOUNCER_WAIT_CRITICAL_MS: number = 10 * 1000;

// PgBouncer's pools are read twice, this far apart.
export const PGBOUNCER_READ_INTERVAL_MS: number = 1000;

/*
 * PgBouncer's pools as the reads found them (SHOW POOLS, SHOW DATABASES), on
 * the PgBouncer that answered: with more than one, each read is one of
 * them, and each holds its own pool.
 */
export interface InstanceCapacityPgBouncerReading {
  // Clients waiting for a connection to PostgreSQL, at each read.
  clientsWaiting: Array<number>;
  // The longest any of them had waited, at either read, in ms.
  maxWaitMs: number;
  // The connections to PostgreSQL its pool for OneUptime holds. Null: not read.
  serverConnections: number | null;
  // How many it may open: its pool size, capped by max_db_connections. Null: not read.
  poolSize: number | null;
}

/*
 * Whether PgBouncer's pools are near their limit: once a client has waited
 * a second, or clients wait at every read, while they were not; and, once
 * they were, until no client waits at any read.
 */
export const isPgBouncerNearLimit: (data: {
  reading: InstanceCapacityPgBouncerReading;
  wasNearLimit: boolean;
}) => boolean = (data: {
  reading: InstanceCapacityPgBouncerReading;
  wasNearLimit: boolean;
}): boolean => {
  const waiting: Array<number> = data.reading.clientsWaiting;

  if (data.reading.maxWaitMs >= PGBOUNCER_WAIT_NEAR_LIMIT_MS) {
    return true;
  }

  if (data.wasNearLimit) {
    return waiting.some((count: number): boolean => {
      return count > 0;
    });
  }

  return (
    waiting.length > 1 &&
    waiting.every((count: number): boolean => {
      return count > 0;
    })
  );
};

/*
 * OneUptime Health's PostgreSQL connections finding behind PgBouncer: its
 * pools open these connections, so raising max_connections alone, or
 * lowering what PgBouncer may open, is the fix - never turning it on.
 */
export const INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX: Readonly<{
  both: string;
  byInstallKind: InstallKindWords;
}> = {
  both: translationKey(
    "PgBouncer opens these connections for OneUptime: raise PostgreSQL's max_connections, or lower what PgBouncer may open (pgbouncer.maxDbConnections in Helm, PGBOUNCER_MAX_DB_CONNECTIONS in Compose) so it leaves room for PostgreSQL's other connections.",
  ),
  byInstallKind: {
    [ServerInstallKind.DockerCompose]: translationKey(
      "PgBouncer opens these connections for OneUptime: raise POSTGRES_MAX_CONNECTIONS in config.env, or lower PGBOUNCER_MAX_DB_CONNECTIONS so PgBouncer leaves room for PostgreSQL's other connections.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "PgBouncer opens these connections for OneUptime: raise PostgreSQL's max_connections, or lower pgbouncer.maxDbConnections in your Helm values so PgBouncer leaves room for PostgreSQL's other connections, and run helm upgrade.",
    ),
  },
};

// Every sentence above, for the locales.
export const INSTALLATION_HEALTH_PGBOUNCER_SENTENCES: ReadonlyArray<string> = [
  INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.both,
  ...Object.values(
    INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.byInstallKind,
  ),
];
