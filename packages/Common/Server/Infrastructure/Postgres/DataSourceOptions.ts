import {
  DatabaseHost,
  DatabaseName,
  DatabasePort,
  DatabaseReadReplicaHost,
  DatabaseReadReplicaPassword,
  DatabaseReadReplicaPort,
  DatabaseReadReplicaUsername,
  DatabaseRejectUnauthorized,
  DatabaseSslCa,
  DatabaseSslCert,
  DatabaseSslKey,
  DatabaseUsername,
  MaxPostgresConnections,
  PostgresConnectionAcquireTimeoutMs,
  PostgresConnectionMaxLifetimeMs,
  PostgresDisableJit,
  PostgresLockTimeoutMs,
  PostgresIdleInTransactionTimeoutMs,
  PostgresIdleSessionTimeoutMs,
  PostgresIdleTimeoutMs,
  PostgresKeepAliveInitialDelayMs,
  PostgresQueryTimeoutMs,
  PostgresSlowQueryLogThresholdMs,
  PostgresStatementTimeoutMs,
  RunDatabaseMigrationsOnBoot,
  ShouldDatabaseSslEnable,
} from "../../../Server/EnvironmentConfig";
import CancelOnTimeoutClient from "./CancelOnTimeoutClient";
import PostgresPassword, { PostgresPasswordOption } from "./PostgresPassword";
import PostgresQueryLogger from "./PostgresQueryLogger";
import PostgresTlsVerification from "./PostgresTlsVerification";
import logger from "../../Utils/Logger";
import Telemetry from "../../Utils/Telemetry";
import AppMetrics from "../../Utils/Telemetry/AppMetrics";
import {
  DatabaseSystemName,
  describeDatabaseError,
} from "../../Utils/Telemetry/DatabaseClientSpan";
import DatabaseType from "../../../Types/DatabaseType";
import Entities from "../../../Models/DatabaseModels/Index";
import { DataSourceOptions } from "typeorm";
import { PostgresConnectionOptions } from "typeorm/driver/postgres/PostgresConnectionOptions";

/*
 * The libpq `options` startup parameter every connection is opened with:
 *
 *   - idle_session_timeout, the server-side backstop for orphaned idle
 *     sessions. Unitless values are milliseconds. It must exceed
 *     idleTimeoutMillis (see EnvironmentConfig), so the pool reaps its
 *     healthy idle connections before the server force-closes them. Omitted
 *     when DATABASE_IDLE_SESSION_TIMEOUT_MS is 0 or negative.
 *   - jit=off. Postgres compiles a statement to machine code when its
 *     estimated cost passes jit_above_cost, and the reads behind incident
 *     and alert rules (a rule with its seven to-many relations, LIMIT 10000)
 *     pass it even on empty tables: on Postgres 15 each spent 170-270 ms
 *     compiling and 4 ms planning and running, seven of them for every
 *     incident or alert created (2026-10-27). OneUptime's statements read a
 *     page of rows, never enough for compiled code to pay that back.
 *
 * `-c jit=off` is ALWAYS emitted regardless of DATABASE_IDLE_SESSION_TIMEOUT_MS
 * so turning off idle_session_timeout (e.g. DATABASE_IDLE_SESSION_TIMEOUT_MS=0)
 * never silently re-enables JIT (#11747). Any caller-supplied PGOPTIONS (such
 * as `-c search_path=...` in test harnesses) are preserved ahead of it so
 * passing `options` never drops them. PgBouncer drops startup parameters:
 * behind it, the chart's own Postgres sets jit = off itself
 * (HelmChart/Docs/Postgres.md).
 */
const JIT_OFF_OPTION_PATTERN: RegExp = /(?:^|\s)-c\s+jit=off(?:\s|$)/i;

export const postgresStartupOptions: (
  idleSessionTimeoutMs: number,
  pgOptions?: string,
  disableJit?: boolean,
) => { options: string } | Record<never, never> = (
  idleSessionTimeoutMs: number,
  pgOptions?: string,
  disableJit: boolean = true,
): { options: string } | Record<never, never> => {
  const parts: Array<string> = [];
  const trimmedPgOptions: string = pgOptions?.trim() || "";

  if (trimmedPgOptions) {
    parts.push(trimmedPgOptions);
  }

  if (idleSessionTimeoutMs > 0) {
    parts.push(`-c idle_session_timeout=${idleSessionTimeoutMs}`);
  }

  if (disableJit && !JIT_OFF_OPTION_PATTERN.test(trimmedPgOptions)) {
    parts.push("-c jit=off");
  }

  if (parts.length === 0) {
    return {};
  }

  return {
    options: parts.join(" "),
  };
};

export interface PostgresReplicationConfig {
  masterHost: string;
  masterPort: number;
  replicaHost: string | null;
  replicaPort: number;
  username: string;
  // A function when it is read from DATABASE_PASSWORD_FILE (PostgresPassword).
  password: PostgresPasswordOption;
  replicaUsername?: string | undefined;
  replicaPassword?: string | undefined;
  database: string;
  ssl:
    | boolean
    | {
        rejectUnauthorized: boolean;
        ca: string | undefined;
        key: string | undefined;
        cert: string | undefined;
      };
}

export type PostgresReplicationBlock = NonNullable<
  PostgresConnectionOptions["replication"]
>;

/*
 * Builds TypeORM's `replication` block when DATABASE_READ_REPLICA_HOST is set,
 * or `{}` when unset so single-primary deployments keep the exact non-replicated
 * pool shape. `defaultMode: "master"` keeps all writes and read-after-write
 * queries on the primary; opt-in read-heavy queries route to the replica via
 * `useReadReplica: true` (`dataSource.createQueryRunner("slave")`).
 */
export const postgresReplicationOptions: (
  config: PostgresReplicationConfig,
) => { replication: PostgresReplicationBlock } | Record<never, never> = (
  config: PostgresReplicationConfig,
): { replication: PostgresReplicationBlock } | Record<never, never> => {
  const trimmedReplicaHost: string = config.replicaHost?.trim() || "";

  if (!trimmedReplicaHost) {
    return {};
  }

  return {
    replication: {
      defaultMode: "master",
      master: {
        host: config.masterHost,
        port: config.masterPort,
        username: config.username,
        password: config.password,
        database: config.database,
        // Checked for the address connected to, when it is one (#12856).
        ssl: PostgresTlsVerification.withHost(config.ssl, config.masterHost),
      },
      slaves: [
        {
          host: trimmedReplicaHost,
          port: config.replicaPort,
          username: config.replicaUsername || config.username,
          password: config.replicaPassword || config.password,
          database: config.database,
          ssl: PostgresTlsVerification.withHost(config.ssl, trimmedReplicaHost),
        },
      ],
    },
  };
};

const databaseSslOptions:
  | boolean
  | {
      rejectUnauthorized: boolean;
      ca: string | undefined;
      key: string | undefined;
      cert: string | undefined;
    } = ShouldDatabaseSslEnable
  ? {
      rejectUnauthorized: DatabaseRejectUnauthorized,
      ca: DatabaseSslCa,
      key: DatabaseSslKey,
      cert: DatabaseSslCert,
    }
  : false;

/*
 * DATABASE_PASSWORD, or with DATABASE_PASSWORD_FILE a function node-postgres
 * calls for every new connection, so a rotated password is used without a
 * restart. See PostgresPassword.
 */
const databasePassword: PostgresPasswordOption =
  PostgresPassword.forConnections();

const replicationOptions:
  | { replication: PostgresReplicationBlock }
  | Record<never, never> = postgresReplicationOptions({
  masterHost: DatabaseHost.toString(),
  masterPort: DatabasePort.toNumber(),
  replicaHost: DatabaseReadReplicaHost
    ? DatabaseReadReplicaHost.toString()
    : null,
  replicaPort: DatabaseReadReplicaPort.toNumber(),
  username: DatabaseUsername,
  password: databasePassword,
  replicaUsername: DatabaseReadReplicaUsername,
  replicaPassword: DatabaseReadReplicaPassword,
  database: DatabaseName,
  ssl: databaseSslOptions,
});

const dataSourceOptions: DataSourceOptions = {
  type: DatabaseType.Postgres,
  host: DatabaseHost.toString(),
  port: DatabasePort.toNumber(),
  username: DatabaseUsername,
  password: databasePassword,
  database: DatabaseName,
  ...("replication" in replicationOptions
    ? { replication: replicationOptions.replication }
    : {}),
  /*
   * The schema migrations are not listed here. A process that never applies
   * them - each runtime pod of the Helm chart, the ingress's sidecar - needs
   * only their names, and loaded over 1,300 modules for nothing.
   * SchemaMigrationRunner loads them where they are applied, and
   * SchemaMigrationWait reads their names (SchemaMigrationList, #12145).
   */
  migrationsTableName: "migrations",
  /*
   * Whether this process applies the schema migrations when it connects
   * (RunDatabaseMigrationsOnBoot: off on runtime pods when a dedicated
   * migrate Job owns them). PostgresDatabase.connect() reads it and applies
   * them through SchemaMigrationRunner, on a connection of their own with a
   * bounded lock wait and retries; it never lets initialize() run them on
   * this pool. With it off, connect() waits for whoever does apply them
   * (SchemaMigrationWait) instead of starting on an older schema. The TypeORM
   * CLI (migration:run, the schema drift check) turns it off and runs them
   * itself.
   */
  migrationsRun: RunDatabaseMigrationsOnBoot,
  /*
   * Run each migration in its own transaction rather than wrapping the whole
   * set in one (TypeORM's "all" default).
   *
   * An empty database — every new install, and the Postgres Schema Drift job —
   * applies all 500+ migrations at once. Under "all", every table, index and
   * foreign key those migrations create holds a lock for the entire run, and
   * the total outgrew Postgres's default lock table
   * (max_locks_per_transaction * max_connections), so the run aborted with
   * "out of shared memory ... increase max_locks_per_transaction". "each"
   * commits after every migration, so peak lock usage is one migration's worth
   * instead of the whole history's, and it no longer scales with the number of
   * migrations.
   *
   * Safe for every existing migration: each is still atomic on its own. It is
   * also more correct for the migrations that `SET LOCAL lock_timeout`, which
   * is transaction-scoped and under "all" would have leaked into every
   * migration that ran after them.
   *
   * "each" is also what lets one migration run outside a transaction: a
   * migration that sets `transaction = false` runs on its own, without one.
   * 1798300000000-AddLlmLogProjectCreatedAtIndex does, because CREATE INDEX
   * CONCURRENTLY cannot run inside a transaction block. Under "all" TypeORM
   * refuses such a migration (ForbiddenTransactionModeOverrideError) and the
   * whole run fails, on every install.
   */
  migrationsTransactionMode: "each",
  entities: Entities,
  applicationName: "oneuptime",
  // Checked for the address connected to, when it is one (#12856).
  ssl: PostgresTlsVerification.withHost(
    databaseSslOptions,
    DatabaseHost.toString(),
  ),
  /*
   * Anything in `extra` is forwarded to the underlying node-postgres pool
   * and client. Pool sizing + timeouts live here because TypeORM's defaults
   * (10 connections, no timeouts) are too small for any non-trivial load.
   */
  extra: {
    /*
     * The client every connection is opened with. It keeps query_timeout
     * below itself: a statement still running when it runs out is cancelled
     * on the database, and its connection closed rather than given back to
     * the pool - so a transaction it held open is rolled back by the
     * database, never committed by the next request to borrow it. Every
     * pool built from these options (the migration runner's, the failure
     * diagnosis') has it too. See CancelOnTimeoutClient.
     */
    Client: CancelOnTimeoutClient,
    max: MaxPostgresConnections,
    idleTimeoutMillis: PostgresIdleTimeoutMs,
    /*
     * Replace every connection once it is PostgresConnectionMaxLifetimeMs
     * old, so none stays open for the life of the process (see
     * EnvironmentConfig for why that matters). pg-pool closes an expired
     * connection when it is idle, never while a query or transaction has it.
     */
    ...(PostgresConnectionMaxLifetimeMs > 0
      ? { maxLifetimeSeconds: PostgresConnectionMaxLifetimeMs / 1000 }
      : {}),
    connectionTimeoutMillis: PostgresConnectionAcquireTimeoutMs,
    statement_timeout: PostgresStatementTimeoutMs,
    query_timeout: PostgresQueryTimeoutMs,
    idle_in_transaction_session_timeout: PostgresIdleInTransactionTimeoutMs,
    /*
     * Bound how long a statement WAITS for a lock, so contention on a hot row
     * fails fast instead of forming a queue (see PostgresLockTimeoutMs).
     *
     * Always enforced on the runtime pool — including when
     * RUN_DATABASE_MIGRATIONS_ON_BOOT=true (Docker Compose, single-pod
     * self-hosted deployments, and migrate.enabled=false) — so runtime traffic
     * on those deployments is never exposed to unbounded row-lock convoys.
     * Schema migrations never run on this pool: SchemaMigrationRunner opens a
     * dedicated connection of its own with DATABASE_MIGRATION_LOCK_TIMEOUT_MS
     * (2 s, below this 3 s) and retries a migration that runs out.
     */
    ...(PostgresLockTimeoutMs > 0
      ? { lock_timeout: PostgresLockTimeoutMs }
      : {}),
    /*
     * Detect dead TCP peers (ungraceful client exit / network partition) so
     * orphaned server-side connections get torn down instead of lingering
     * until the OS keepalive default (~2h).
     */
    keepAlive: true,
    keepAliveInitialDelayMillis: PostgresKeepAliveInitialDelayMs,
    /*
     * GUCs node-postgres has no first-class option for, in the libpq
     * `options` startup parameter (see postgresStartupOptions).
     */
    ...postgresStartupOptions(
      PostgresIdleSessionTimeoutMs,
      process.env["PGOPTIONS"],
      PostgresDisableJit,
    ),
  },
  /*
   * Log any query slower than the configured threshold so we can find
   * offenders in production. TypeORM emits these via the configured
   * logger, which writes to stdout as its `advanced-console` logger does -
   * and says when a statement was only waiting for this process's blocked
   * event loop, not for Postgres (PostgresQueryLogger, #10108).
   */
  maxQueryExecutionTime: PostgresSlowQueryLogThresholdMs,
  logger: new PostgresQueryLogger({
    slowQueryThresholdMs: PostgresSlowQueryLogThresholdMs,
  }),
  /*
   * Route idle-client pg-pool errors through OneUptime's logger and error
   * counter. TypeORM's default handler writes to `logger.log("warn", ...)`
   * which is silently dropped when `PostgresQueryLogger` has no `options`
   * array enabled.
   */
  poolErrorHandler: (error: unknown): void => {
    logger.error("Postgres pool raised an error");
    logger.error(error);
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getDbErrorCounter === "function"
      ) {
        const described: { type: string } = describeDatabaseError(
          DatabaseSystemName.Postgres,
          error,
        );
        AppMetrics.getDbErrorCounter().add(1, {
          "db.system.name": DatabaseSystemName.Postgres,
          "db.operation.name": "POOL",
          "db.pool.role": "primary",
          "error.type": described.type,
        });
      }
    } catch {
      // Metrics must never throw inside pg-pool's error listener.
    }
  },
  synchronize: false,
};

export default dataSourceOptions;
