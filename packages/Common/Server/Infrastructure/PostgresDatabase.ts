import logger from "../Utils/Logger";
import {
  DatabaseConnectionShares,
  DatabaseMaxQueueJobConnections,
  DatabaseName,
  DatabaseQueueJobConnectionTimeoutMs,
  DatabaseUsername,
  DisableQueueWorkers,
  MaxPostgresConnections,
  PostgresDisableJit,
  ProbeSchedulingMaxConcurrentMonitorTestRequests,
  ProbeSchedulingMaxConcurrentRequests,
  ReceivesIngressTraffic,
} from "../EnvironmentConfig";
import { parseBooleanEnvVar } from "../Utils/EnvParse";
import QueueJobConnections, {
  QueueJobConnectionLimits,
} from "./Postgres/QueueJobConnections";
import DatabaseDataSourceOptions from "./Postgres/DataSourceOptions";
import SchemaMigrationRunner, {
  SCHEMA_MIGRATION_LOCK_POLICY,
  SchemaMigrationLockTimeoutError,
} from "./Postgres/SchemaMigrationRunner";
import SchemaMigrationWait, {
  SCHEMA_MIGRATION_WAIT_POLICY,
  SchemaMigrationWaitTimeoutError,
} from "./Postgres/SchemaMigrationWait";
import ClickhouseSchemaSyncWait from "./Postgres/ClickhouseSchemaSyncWait";
import { SchemaMigrationRunnerLockTimeoutError } from "./Postgres/SchemaMigrationRunnerLock";
import PreUpgradeBackup, {
  PreUpgradeBackupError,
} from "./Postgres/PreUpgradeBackup";
import { recordSchemaMigrationFailureBestEffort } from "../Utils/Database/MigrationFailureLog";
import PostgresTlsVerification from "./Postgres/PostgresTlsVerification";
import MigrationRunRecorder from "../Utils/Database/MigrationRunRecorder";
import { recordSchemaMigrationsRan } from "./Postgres/SchemaMigrationsRanChange";
import Exception from "../../Types/Exception/Exception";
import DatastoreWait, { Datastore } from "./DatastoreWait";
import { DataSource, DataSourceOptions, QueryRunner } from "typeorm";
import { createDatabase, dropDatabase } from "typeorm-extension";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import PostgresQuerySpans from "../Utils/Telemetry/PostgresQuerySpans";
import EntityMetadataLookup from "./Postgres/EntityMetadataLookup";
import QueryPropertyNames from "./Postgres/QueryPropertyNames";
import TypeOrmPatchVersion, {
  PATCHED_TYPEORM_VERSION,
} from "./Postgres/TypeOrmPatchVersion";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";

export type DatabaseSourceOptions = DataSourceOptions;
export type DatabaseSource = DataSource;
export type DatabaseQueryRunner = QueryRunner;

export interface PostgresSessionDiagnostics {
  checkedAt: string;
  lockTimeout: string | null;
  lockTimeoutMs: number | null;
  expectedLockTimeoutMs: number | null;
  lockTimeoutStripped: boolean;
  jit: string | null;
  expectedJitOff: boolean;
  jitStripped: boolean;
  statementTimeout: string | null;
  statementTimeoutMs: number | null;
  expectedStatementTimeoutMs: number | null;
  statementTimeoutStripped: boolean;
  startupParametersStripped: boolean;
  warnings: Array<string>;
  error?: string | undefined;
}

const JIT_OFF_STARTUP_OPTION_PATTERN: RegExp = /(?:^|\s)-c\s+jit=off(?:\s|$)/i;

/*
 * Parses Postgres duration strings returned by `SHOW lock_timeout` /
 * `SHOW statement_timeout` (e.g. "0", "3s", "500ms", "1min") into
 * milliseconds. Returns null when the input cannot be parsed.
 */
export function parsePostgresDurationToMs(
  raw: string | null | undefined,
): number | null {
  if (typeof raw !== "string") {
    return null;
  }

  const trimmed: string = raw.trim().toLowerCase();

  if (!trimmed) {
    return null;
  }

  if (trimmed === "0") {
    return 0;
  }

  const match: RegExpMatchArray | null = trimmed.match(
    /^(\d+(?:\.\d+)?)\s*(us|ms|s|min|h|d)?$/,
  );

  if (!match || !match[1]) {
    return null;
  }

  const amount: number = Number(match[1]);

  if (!Number.isFinite(amount)) {
    return null;
  }

  const unit: string = match[2] || "ms";

  switch (unit) {
    case "us":
      return amount / 1000;
    case "ms":
      return amount;
    case "s":
      return amount * 1000;
    case "min":
      return amount * 60 * 1000;
    case "h":
      return amount * 60 * 60 * 1000;
    case "d":
      return amount * 24 * 60 * 60 * 1000;
    default:
      return null;
  }
}

export interface PostgresReadReplicaStatus {
  configured: boolean;
  connected: boolean;
  error?: string | undefined;
  checkedAt?: string | undefined;
}

export interface PostgresReadReplicaFallbackStats {
  fallbackCount: number;
  lastError: string | null;
  lastFallbackAt: string | null;
}

/*
 * Postgres SQLSTATE codes that indicate a standby read replica disconnected,
 * restarted, or cancelled a query due to a hot-standby recovery conflict.
 */
export const READ_REPLICA_FAILOVER_SQLSTATE_CODES: ReadonlyArray<string> = [
  "40001", // serialization_failure / hot-standby conflict with recovery
  "57P01", // admin_shutdown
  "57P02", // crash_shutdown
  "57P03", // cannot_connect_now
];

/*
 * Node.js / OS network error codes indicating the read replica endpoint is
 * unreachable or dropped the socket.
 */
export const READ_REPLICA_FAILOVER_ERRNO_CODES: ReadonlyArray<string> = [
  "ECONNREFUSED",
  "ETIMEDOUT",
  "ENOTFOUND",
  "ECONNRESET",
  "EPIPE",
  "EHOSTUNREACH",
  "ENETUNREACH",
  "EAI_AGAIN",
];

const POSTGRES_CONNECTION_EXCEPTION_SQLSTATE: RegExp = /^08[0-9A-Z]{3}$/;

const READ_REPLICA_FAILOVER_MESSAGE_PATTERN: RegExp =
  /connection terminated|connection ended unexpectedly|client has encountered a connection error|timeout exceeded when trying to connect|conflict with recovery|server closed the connection unexpectedly|socket hang up|the database system is shutting down|the database system is starting up|terminating connection due to administrator command|econnrefused|etimedout|enotfound|econnreset|ehostunreach|enetunreach/i;

export default class Database {
  protected static dataSourceOptions: DataSourceOptions | null = null;
  protected static dataSource: DataSource | null = null;
  protected static sessionDiagnostics: PostgresSessionDiagnostics | null = null;
  private static readReplicaFallbackCount: number = 0;
  private static readReplicaLastFallbackError: string | null = null;
  private static readReplicaLastFallbackAt: string | null = null;

  /*
   * No @CaptureSpan on the accessors: getRepository() calls two of them
   * before every query, so a span each made up much of a job's trace and
   * said nothing. The statements themselves are traced - see
   * PostgresQuerySpans.
   */
  public static getDatasourceOptions(): DataSourceOptions {
    this.dataSourceOptions = DatabaseDataSourceOptions;
    return this.dataSourceOptions;
  }

  public static getDataSource(): DataSource | null {
    return this.dataSource;
  }

  /*
   * Snapshot from the post-connect runtime session check
   * (verifyRuntimeSessionSettings). Untraced like the other accessors so
   * health/diagnostic readers pay no span overhead.
   */
  public static getSessionDiagnostics(): PostgresSessionDiagnostics | null {
    return this.sessionDiagnostics;
  }

  public static isConnected(): boolean {
    return Boolean(this.dataSource?.isInitialized);
  }

  /*
   * Whether the live DataSource has a configured read-replica pool (TypeORM
   * `replication.slaves`). Kept untraced like the other accessors above so
   * opt-in replica reads pay no span overhead on every query.
   */
  public static hasReadReplica(): boolean {
    const driver: { isReplicated?: boolean } | undefined = this.dataSource
      ?.driver as { isReplicated?: boolean } | undefined;

    return Boolean(driver?.isReplicated);
  }

  /*
   * Returns true only when `error` is a genuine read-replica connectivity or
   * hot-standby recovery conflict failure that is safe to retry against the
   * primary. Caller/application errors (BadDataException, SQL syntax errors,
   * constraint violations, etc.) return false so they are never swallowed.
   */
  public static isReadReplicaFailoverError(error: unknown): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    if (error instanceof Exception) {
      return false;
    }

    const candidates: Array<Record<string, unknown>> = [];
    const pushCandidate: (value: unknown) => void = (value: unknown): void => {
      if (value && typeof value === "object") {
        candidates.push(value as Record<string, unknown>);
      }
    };

    pushCandidate(error);
    pushCandidate((error as { driverError?: unknown }).driverError);
    pushCandidate((error as { cause?: unknown }).cause);

    const aggregateErrors: unknown = (error as { errors?: unknown }).errors;
    if (Array.isArray(aggregateErrors)) {
      for (const nested of aggregateErrors) {
        pushCandidate(nested);
      }
    }

    for (const candidate of candidates) {
      for (const rawCode of [
        candidate["code"],
        candidate["errno"],
        candidate["postgresErrorCode"],
      ]) {
        if (typeof rawCode !== "string" || !rawCode) {
          continue;
        }

        if (
          READ_REPLICA_FAILOVER_SQLSTATE_CODES.includes(rawCode) ||
          POSTGRES_CONNECTION_EXCEPTION_SQLSTATE.test(rawCode) ||
          READ_REPLICA_FAILOVER_ERRNO_CODES.includes(rawCode.toUpperCase())
        ) {
          return true;
        }
      }

      if (
        typeof candidate["message"] === "string" &&
        READ_REPLICA_FAILOVER_MESSAGE_PATTERN.test(candidate["message"])
      ) {
        return true;
      }
    }

    return false;
  }

  public static recordReadReplicaFallback(error: unknown): void {
    this.readReplicaFallbackCount += 1;
    this.readReplicaLastFallbackError =
      error instanceof Error ? error.message : String(error);
    this.readReplicaLastFallbackAt = new Date().toISOString();
  }

  public static getReadReplicaFallbackStats(): PostgresReadReplicaFallbackStats {
    return {
      fallbackCount: this.readReplicaFallbackCount,
      lastError: this.readReplicaLastFallbackError,
      lastFallbackAt: this.readReplicaLastFallbackAt,
    };
  }

  public static resetReadReplicaFallbackStats(): void {
    this.readReplicaFallbackCount = 0;
    this.readReplicaLastFallbackError = null;
    this.readReplicaLastFallbackAt = null;
  }

  public static readPoolSnapshots(): Array<{
    role: "primary" | "replica";
    total: number;
    idle: number;
    waiting: number;
  }> {
    interface PgPoolLike {
      totalCount?: number;
      idleCount?: number;
      waitingCount?: number;
    }

    const driver:
      | {
          master?: PgPoolLike | undefined;
          slaves?: Array<PgPoolLike> | undefined;
        }
      | undefined = this.dataSource?.driver as
      | {
          master?: PgPoolLike | undefined;
          slaves?: Array<PgPoolLike> | undefined;
        }
      | undefined;

    if (!driver) {
      return [];
    }

    const snapshots: Array<{
      role: "primary" | "replica";
      total: number;
      idle: number;
      waiting: number;
    }> = [];

    if (driver.master && typeof driver.master.totalCount === "number") {
      snapshots.push({
        role: "primary",
        total: driver.master.totalCount || 0,
        idle: driver.master.idleCount || 0,
        waiting: driver.master.waitingCount || 0,
      });
    }

    if (Array.isArray(driver.slaves) && driver.slaves.length > 0) {
      let total: number = 0;
      let idle: number = 0;
      let waiting: number = 0;
      let found: boolean = false;

      for (const slave of driver.slaves) {
        if (slave && typeof slave.totalCount === "number") {
          found = true;
          total += slave.totalCount || 0;
          idle += slave.idleCount || 0;
          waiting += slave.waitingCount || 0;
        }
      }

      if (found) {
        snapshots.push({
          role: "replica",
          total,
          idle,
          waiting,
        });
      }
    }

    return snapshots;
  }

  // Where a connection goes, without credentials: "postgres:5432".
  private static describeTarget(options: DataSourceOptions): string {
    const { host, port } = options as {
      host?: string | undefined;
      port?: number | undefined;
    };

    return `${host || "localhost"}:${port || 5432}`;
  }

  @CaptureSpan()
  public static async connect(): Promise<DataSource> {
    /*
     * Idempotent: a second connect() must not overwrite (and thereby orphan)
     * the existing pool. Return the live DataSource instead of building a new
     * one.
     */
    if (this.dataSource?.isInitialized) {
      return this.dataSource;
    }

    /*
     * A CLIENT span for each statement a traced request or job sends -
     * installed before the first data source below exists.
     */
    PostgresQuerySpans.install();

    /*
     * TypeORM finds an entity's metadata by name through an index, not by
     * walking every entity on every query (EntityMetadataLookup).
     */
    EntityMetadataLookup.install();

    /*
     * And reads each entity's property names once, not on every query it
     * builds (QueryPropertyNames).
     */
    QueryPropertyNames.install();

    /*
     * Both, and PagedFind's one-query pages, stand aside on a TypeORM they
     * were not written for (TypeOrmPatchVersion): say so once, as that is
     * slower.
     */
    if (!TypeOrmPatchVersion.isPatchedVersion()) {
      logger.warn(
        `TypeORM ${TypeOrmPatchVersion.getInstalledVersion() || "(version unknown)"} is not ${PATCHED_TYPEORM_VERSION}, the version OneUptime's query patches were written for: TypeORM's own query code runs instead.`,
      );
    }

    const dataSourceOptions: DataSourceOptions = this.getDatasourceOptions();

    /*
     * Whether this process applies the schema migrations (see
     * RunDatabaseMigrationsOnBoot). They are applied by SchemaMigrationRunner
     * on a connection of its own, with a bounded lock wait and retries, never
     * by initialize() on this pool: `migrationsRun` is switched off below. A
     * process that does not apply them waits for them instead.
     */
    const runsSchemaMigrations: boolean =
      (dataSourceOptions as { migrationsRun?: boolean }).migrationsRun === true;

    /*
     * Whether the line that PostgreSQL's certificate did not verify was
     * said: once, on the first round it failed so (#12856).
     */
    let isTlsVerificationFailureLogged: boolean = false;

    try {
      /*
       * Each round connects, and applies or waits for the schema migrations;
       * DatastoreWait says why a round failed, and how long to wait for the
       * next: until PostgreSQL answers while the App starts (BootStatus),
       * three more rounds otherwise.
       */
      const dataSource: DataSource = await DatastoreWait.connect<DataSource>({
        datastore: Datastore.Postgres,
        target: this.describeTarget(dataSourceOptions),
        /*
         * The runner already spent its whole retry window on a lock, or the
         * wait its whole timeout - for the migrate Job, or for its turn while
         * another process applied the migrations (#12890); another round of
         * either would only hold the deploy longer. Nor is the backup an
         * upgrade takes first tried again when it did not succeed (#12908):
         * what stopped it says so, and nothing was migrated.
         */
        isFatal: (err: unknown): boolean => {
          return (
            err instanceof SchemaMigrationLockTimeoutError ||
            err instanceof SchemaMigrationWaitTimeoutError ||
            err instanceof SchemaMigrationRunnerLockTimeoutError ||
            err instanceof PreUpgradeBackupError
          );
        },
        attempt: async (): Promise<DataSource> => {
          let dataSource: DataSource | null = null;

          try {
            dataSource = await new DataSource({
              ...dataSourceOptions,
              migrationsRun: false,
            } as DataSourceOptions).initialize();

            if (runsSchemaMigrations) {
              const pool: DataSource = dataSource;
              const appliedMigrations: Array<string> =
                await SchemaMigrationRunner.runPendingMigrations(
                  dataSourceOptions,
                  SCHEMA_MIGRATION_LOCK_POLICY,
                  /*
                   * This pool sees whether a migration that runs long waits
                   * for a lock: the migrations' own connection is busy with
                   * it (#12884). And the run's row is written through it, for
                   * every build to read (#12883). With the Enterprise
                   * Edition's backups set up, a backup is taken first, and
                   * read through it (#12908).
                   */
                  {
                    observer: pool,
                    recorder: MigrationRunRecorder,
                    beforeApplying: async (
                      pendingMigrations: Array<string> | null,
                    ): Promise<void> => {
                      await PreUpgradeBackup.takeBeforeMigrating({
                        database: pool,
                        pendingMigrations,
                        options: {
                          recorder: MigrationRunRecorder,
                          recorderDataSource: pool,
                        },
                      });
                    },
                  },
                );

              /*
               * The migrations that ran, for OneUptime Health's record of
               * what changed on the server (#12800): none when another
               * process applied them in its turn. Never throws.
               */
              await recordSchemaMigrationsRan({
                queryable: dataSource,
                migrations: appliedMigrations,
              });
            } else {
              /*
               * Someone else applies them - in the Helm chart the migrate
               * Job, which by default runs while the new pods start. Code
               * running on the older schema fails every query that needs
               * what the missing migrations add, so hold the boot until they
               * are applied (bounded: DATABASE_MIGRATION_WAIT_TIMEOUT_MS).
               * The pool is not handed out meanwhile, so the process is not
               * connected, not started and not ready.
               */
              const waitStartedAt: number = Date.now();

              await SchemaMigrationWait.waitForPendingMigrations(dataSource);

              /*
               * Then for the ClickHouse schema of this release, which the Job
               * syncs right after (#12891): within what is left of the same
               * timeout, and never failing the start.
               */
              await ClickhouseSchemaSyncWait.waitForSync(dataSource, {
                ...SCHEMA_MIGRATION_WAIT_POLICY,
                timeoutInMs: Math.max(
                  0,
                  SCHEMA_MIGRATION_WAIT_POLICY.timeoutInMs -
                    (Date.now() - waitStartedAt),
                ),
              });
            }

            logger.debug("Postgres Database Connected");
            this.dataSource = dataSource;
            return dataSource;
          } catch (err) {
            /*
             * A certificate that did not verify: say that it was TLS
             * verification that refused it, and what to set (#12856).
             * DatastoreWait says each round that TLS failed; the App waits
             * at boot without giving up, so this is said on the first.
             */
            const tlsVerificationFailure: string | null =
              isTlsVerificationFailureLogged
                ? null
                : PostgresTlsVerification.describe(err);

            if (tlsVerificationFailure) {
              logger.error(tlsVerificationFailure);
              isTlsVerificationFailureLogged = true;
            }

            /*
             * As initialize() did when a migration failed: drop the pool,
             * without letting a failure to close it replace the real error.
             */
            if (dataSource?.isInitialized) {
              await dataSource.destroy().catch((destroyError: unknown) => {
                logger.warn(
                  "Could not close the Postgres pool after a failure",
                );
                logger.warn(destroyError);
              });
            }

            throw err;
          }
        },
      });

      /*
       * Verify that Postgres actually kept the runtime startup GUCs
       * (lock_timeout, jit, statement_timeout) and that a pooler such as
       * PgBouncer in transaction mode did not silently strip them. Best-effort:
       * never fails connect(), and records a diagnostic snapshot for Admin
       * Health.
       */
      await this.verifyRuntimeSessionSettings(dataSource, dataSourceOptions);

      /*
       * Queue jobs hold at most their share of this pool, so requests always
       * have the rest however busy the jobs are (QueueJobConnections), and
       * one waits up to DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS for a
       * connection, not the few seconds a request waits (#12158). Wherever
       * this process runs the queue workers: the Helm chart's worker pods,
       * which serve no requests, keep the whole pool for their jobs, and
       * their jobs wait as long.
       */
      const queueJobConnectionLimits: QueueJobConnectionLimits | null =
        QueueJobConnections.limitsFor({
          runsQueueWorkers: !DisableQueueWorkers,
          poolSize: MaxPostgresConnections,
          maxQueueJobConnections: DatabaseMaxQueueJobConnections,
          maxWaitMs: DatabaseQueueJobConnectionTimeoutMs,
        });

      if (queueJobConnectionLimits) {
        const limiter: ReturnType<typeof QueueJobConnections.install> =
          QueueJobConnections.install(dataSource, queueJobConnectionLimits);

        if (typeof AppMetrics.registerQueueJobConnectionGauges === "function") {
          AppMetrics.registerQueueJobConnectionGauges(() => {
            return {
              running: limiter.runningCount(),
              waiting: limiter.waitingCount(),
            };
          });
        }

        const jobWait: string = `a job waits up to ${queueJobConnectionLimits.maxWaitMs}\u00A0ms for one (DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS)`;

        logger.info(
          ReceivesIngressTraffic
            ? `Postgres pool: ${MaxPostgresConnections} connections. Queue jobs hold at most ${queueJobConnectionLimits.maxConnections} (DATABASE_MAX_QUEUE_JOB_CONNECTIONS), and ${jobWait}. Probe scheduling runs at most ${ProbeSchedulingMaxConcurrentRequests} requests at once (PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS) and ${ProbeSchedulingMaxConcurrentMonitorTestRequests} Test Monitor fetches (PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS), so requests always have ${DatabaseConnectionShares.connectionsKeptForRequests}.`
            : `Postgres pool: ${MaxPostgresConnections} connections. This process serves no requests (RECEIVES_INGRESS_TRAFFIC=false), so queue jobs hold up to ${queueJobConnectionLimits.maxConnections} (DATABASE_MAX_QUEUE_JOB_CONNECTIONS), and ${jobWait}.`,
        );
      }

      if (typeof AppMetrics.registerPostgresPoolGauges === "function") {
        AppMetrics.registerPostgresPoolGauges(() => {
          return this.readPoolSnapshots();
        });
      }

      /*
       * Drain the pool on shutdown. Registered here (after a successful
       * connect) so we never register cleanup for a pool that was never
       * created, and — thanks to GracefulShutdown deduping by name — exactly
       * once even if connect() is somehow reached twice.
       */
      GracefulShutdown.registerHandler(
        "PostgresDatabase",
        ShutdownPriority.DataStores,
        () => {
          return this.disconnect();
        },
      );

      return dataSource;
    } catch (err) {
      logger.error("Postgres Database Connection Failed");
      logger.error(err);

      /*
       * When this process runs schema migrations on boot (migrationsRun=true),
       * connect() also fails if a migration threw. Record which migration
       * failed and why — on a throwaway connection, since the DataSource above
       * is unusable — so the admin health page can explain the pending schema.
       * Best-effort and self-contained: it never throws and never masks `err`.
       */
      await recordSchemaMigrationFailureBestEffort(dataSourceOptions, err);

      throw err;
    }
  }

  /*
   * Lightweight post-connect runtime check: queries `SHOW lock_timeout`,
   * `SHOW jit`, and `SHOW statement_timeout` once after connect to detect when
   * an external PgBouncer (especially in transaction pool mode with
   * ignore_startup_parameters) stripped client startup options. Logs clear
   * actionable ALTER ROLE / pgbouncer.ini guidance and stores a snapshot
   * readable via getSessionDiagnostics(). Best-effort: never throws.
   */
  public static async verifyRuntimeSessionSettings(
    dataSource?: DataSource | null,
    options?: DataSourceOptions | null,
  ): Promise<PostgresSessionDiagnostics | null> {
    const targetDataSource: DataSource | null = dataSource ?? this.dataSource;

    if (!targetDataSource || !targetDataSource.isInitialized) {
      return null;
    }

    const targetOptions: DataSourceOptions | null =
      options ?? this.dataSourceOptions ?? DatabaseDataSourceOptions;
    const extra: Record<string, unknown> =
      (targetOptions as { extra?: Record<string, unknown> } | null)?.extra ||
      {};

    const rawExpectedLockTimeout: unknown = extra["lock_timeout"];
    const expectedLockTimeoutMs: number | null =
      typeof rawExpectedLockTimeout === "number" &&
      Number.isFinite(rawExpectedLockTimeout) &&
      rawExpectedLockTimeout > 0
        ? rawExpectedLockTimeout
        : null;

    const rawExpectedStatementTimeout: unknown = extra["statement_timeout"];
    const expectedStatementTimeoutMs: number | null =
      typeof rawExpectedStatementTimeout === "number" &&
      Number.isFinite(rawExpectedStatementTimeout) &&
      rawExpectedStatementTimeout > 0
        ? rawExpectedStatementTimeout
        : null;

    const rawStartupOptions: unknown = extra["options"];
    const expectedJitOff: boolean =
      typeof rawStartupOptions === "string"
        ? JIT_OFF_STARTUP_OPTION_PATTERN.test(rawStartupOptions)
        : PostgresDisableJit &&
          parseBooleanEnvVar("DATABASE_DISABLE_JIT", true);

    const checkedAt: string = new Date().toISOString();

    const extractShowValue: (rows: unknown, key: string) => string | null = (
      rows: unknown,
      key: string,
    ): string | null => {
      if (!Array.isArray(rows) || rows.length === 0) {
        return null;
      }

      const firstRow: unknown = rows[0];

      if (!firstRow || typeof firstRow !== "object") {
        return null;
      }

      const record: Record<string, unknown> = firstRow as Record<
        string,
        unknown
      >;
      const direct: unknown = record[key];

      if (typeof direct === "string") {
        return direct.trim();
      }

      const values: Array<unknown> = Object.values(record);
      return typeof values[0] === "string" ? values[0].trim() : null;
    };

    try {
      const lockTimeoutRows: unknown =
        await targetDataSource.query("SHOW lock_timeout");
      const jitRows: unknown = await targetDataSource.query("SHOW jit");
      const statementTimeoutRows: unknown = await targetDataSource.query(
        "SHOW statement_timeout",
      );

      const lockTimeout: string | null = extractShowValue(
        lockTimeoutRows,
        "lock_timeout",
      );
      const lockTimeoutMs: number | null =
        parsePostgresDurationToMs(lockTimeout);

      const jitRaw: string | null = extractShowValue(jitRows, "jit");
      const jit: string | null = jitRaw ? jitRaw.toLowerCase() : null;

      const statementTimeout: string | null = extractShowValue(
        statementTimeoutRows,
        "statement_timeout",
      );
      const statementTimeoutMs: number | null =
        parsePostgresDurationToMs(statementTimeout);

      const lockTimeoutStripped: boolean = Boolean(
        expectedLockTimeoutMs !== null &&
          expectedLockTimeoutMs > 0 &&
          lockTimeoutMs === 0,
      );
      const jitStripped: boolean = Boolean(expectedJitOff && jit === "on");
      const statementTimeoutStripped: boolean = Boolean(
        expectedStatementTimeoutMs !== null &&
          expectedStatementTimeoutMs > 0 &&
          statementTimeoutMs === 0,
      );

      const escapeIdentifier: (value: string) => string = (
        value: string,
      ): string => {
        return value.replace(/"/g, '""');
      };

      const role: string = escapeIdentifier(
        String(
          (targetOptions as { username?: unknown } | null)?.username ||
            DatabaseUsername ||
            "postgres",
        ),
      );
      const database: string = escapeIdentifier(
        String(
          (targetOptions as { database?: unknown } | null)?.database ||
            DatabaseName ||
            "oneuptimedb",
        ),
      );

      const warnings: Array<string> = [];

      if (lockTimeoutStripped) {
        warnings.push(
          `Postgres session lock_timeout is 0 (expected ${expectedLockTimeoutMs}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce lock_timeout on the Postgres role so row-lock convoys cannot stall the pool: ALTER ROLE "${role}" IN DATABASE "${database}" SET lock_timeout = '${expectedLockTimeoutMs}ms';`,
        );
      }

      if (jitStripped) {
        warnings.push(
          `Postgres session jit is "on" (expected "off"). A connection pooler such as PgBouncer in transaction mode likely stripped libpq startup options (ignore_startup_parameters in pgbouncer.ini). Disable JIT on the Postgres role or database to avoid 170-270ms per-query compilation stalls: ALTER ROLE "${role}" IN DATABASE "${database}" SET jit = off;`,
        );
      }

      if (statementTimeoutStripped) {
        warnings.push(
          `Postgres session statement_timeout is 0 (expected ${expectedStatementTimeoutMs}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce statement_timeout on the Postgres role: ALTER ROLE "${role}" IN DATABASE "${database}" SET statement_timeout = '${expectedStatementTimeoutMs}ms';`,
        );
      }

      for (const warning of warnings) {
        logger.warn(warning);
      }

      const diagnostics: PostgresSessionDiagnostics = {
        checkedAt,
        lockTimeout,
        lockTimeoutMs,
        expectedLockTimeoutMs,
        lockTimeoutStripped,
        jit,
        expectedJitOff,
        jitStripped,
        statementTimeout,
        statementTimeoutMs,
        expectedStatementTimeoutMs,
        statementTimeoutStripped,
        startupParametersStripped:
          lockTimeoutStripped || jitStripped || statementTimeoutStripped,
        warnings,
      };

      this.sessionDiagnostics = diagnostics;
      return diagnostics;
    } catch (err) {
      const errorMessage: string =
        err instanceof Error ? err.message : String(err);

      logger.debug(
        `Could not verify Postgres runtime session settings: ${errorMessage}`,
      );

      const diagnostics: PostgresSessionDiagnostics = {
        checkedAt,
        lockTimeout: null,
        lockTimeoutMs: null,
        expectedLockTimeoutMs,
        lockTimeoutStripped: false,
        jit: null,
        expectedJitOff,
        jitStripped: false,
        statementTimeout: null,
        statementTimeoutMs: null,
        expectedStatementTimeoutMs,
        statementTimeoutStripped: false,
        startupParametersStripped: false,
        warnings: [],
        error: errorMessage,
      };

      this.sessionDiagnostics = diagnostics;
      return diagnostics;
    }
  }

  @CaptureSpan()
  public static async disconnect(): Promise<void> {
    if (this.dataSource) {
      await this.dataSource.destroy();
      this.dataSource = null;
    }
    this.sessionDiagnostics = null;
    this.resetReadReplicaFallbackStats();
  }

  @CaptureSpan()
  public static async checkReadReplicaStatus(): Promise<PostgresReadReplicaStatus> {
    const checkedAt: string = new Date().toISOString();
    const configured: boolean = this.hasReadReplica();

    if (!configured) {
      return {
        configured: false,
        connected: false,
        checkedAt,
      };
    }

    if (!this.dataSource?.isInitialized) {
      return {
        configured: true,
        connected: false,
        error: "Postgres DataSource is not initialized.",
        checkedAt,
      };
    }

    let queryRunner: QueryRunner | null = null;

    try {
      queryRunner = this.dataSource.createQueryRunner("slave");
      const result: unknown = await queryRunner.query("SELECT 1");

      if (!result) {
        return {
          configured: true,
          connected: false,
          error: "Read replica returned an empty response to SELECT 1.",
          checkedAt,
        };
      }

      return {
        configured: true,
        connected: true,
        checkedAt,
      };
    } catch (err) {
      const errorMessage: string =
        err instanceof Error ? err.message : String(err);

      logger.warn(`Postgres read replica health check failed: ${errorMessage}`);

      return {
        configured: true,
        connected: false,
        error: errorMessage,
        checkedAt,
      };
    } finally {
      if (queryRunner) {
        await queryRunner.release().catch((releaseErr: unknown) => {
          logger.warn("Could not release read replica health-check runner");
          logger.warn(releaseErr);
        });
      }
    }
  }

  @CaptureSpan()
  public static async checkConnnectionStatus(): Promise<boolean> {
    // SELECT 1 round-trips a connection without scanning any user table.
    try {
      const result: any = await this.dataSource?.query(`SELECT 1`);

      if (!result) {
        return false;
      }

      return true;
    } catch (err) {
      logger.error("Postgres Connection Lost");
      logger.error(err);
      return false;
    }
  }

  @CaptureSpan()
  public static async dropDatabase(): Promise<void> {
    await dropDatabase({
      options: this.getDatasourceOptions(),
    });
    this.dataSource = null;
    this.dataSourceOptions = null;
  }

  @CaptureSpan()
  public static async createDatabase(): Promise<void> {
    await createDatabase({
      options: this.getDatasourceOptions(),
      ifNotExist: true,
    });
  }

  @CaptureSpan()
  public static async createAndConnect(): Promise<void> {
    await this.createDatabase();
    await this.connect();
  }

  @CaptureSpan()
  public static async disconnectAndDropDatabase(): Promise<void> {
    // Drop the database. Since this is the in-mem db, it will be destroyed.
    await this.disconnect();
    await this.dropDatabase();
  }
}
