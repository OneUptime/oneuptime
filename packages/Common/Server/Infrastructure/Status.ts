// This class checks the status of all the datasources.
import Sleep from "../../Types/Sleep";
import logger from "../Utils/Logger";
import { ClickhouseAppInstance } from "./ClickhouseDatabase";
import PostgresAppInstance from "./PostgresDatabase";
import Redis from "./Redis";
import DatabaseNotConnectedException from "../../Types/Exception/DatabaseNotConnectedException";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

export default class InfrastructureStatus {
  /*
   * Per-datastore probe timeout (ms) and total wall-clock ceiling (ms) across
   * retries. Both stay strictly under Kubernetes's default
   * `readinessProbe.timeoutSeconds` (5s) so a hanging Postgres or Valkey TCP
   * connection cannot stall `/status/ready` for 17-32s across sequential
   * retries and get killed before StatusAPI can respond and cache the failure.
   */
  public static readonly DEFAULT_CHECK_TIMEOUT_MS: number = 1500;
  public static readonly DEFAULT_TOTAL_TIMEOUT_MS: number = 3000;
  private static readonly RETRY_DELAY_MS: number = 1000;

  private static async runDatastoreCheckWithTimeout(
    datastoreName: string,
    checkFn: () => Promise<boolean>,
    timeoutMs: number,
  ): Promise<boolean> {
    if (timeoutMs <= 0) {
      throw new DatabaseNotConnectedException(
        `${datastoreName} status check timed out.`,
      );
    }

    let timer: ReturnType<typeof setTimeout> | null = null;
    const checkPromise: Promise<boolean> = Promise.resolve().then(() => {
      return checkFn();
    });

    // Prevent unhandled rejections if the underlying driver rejects after timeout.
    checkPromise.catch(() => {
      return undefined;
    });

    const timeoutPromise: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (reason: Error) => void) => {
        timer = setTimeout(() => {
          reject(
            new DatabaseNotConnectedException(
              `${datastoreName} status check timed out.`,
            ),
          );
        }, timeoutMs);

        if (
          timer &&
          typeof (timer as { unref?: () => void }).unref === "function"
        ) {
          (timer as { unref: () => void }).unref();
        }
      },
    );

    try {
      return await Promise.race([checkPromise, timeoutPromise]);
    } finally {
      if (timer !== null) {
        clearTimeout(timer);
      }
    }
  }

  @CaptureSpan()
  public static async checkStatus(data: {
    checkRedisStatus: boolean;
    checkPostgresStatus: boolean;
    checkClickhouseStatus: boolean;
    checkTimeoutMs?: number | undefined;
  }): Promise<void> {
    logger.info("Checking infrastructure status");

    const checkTimeoutMs: number =
      data.checkTimeoutMs ?? this.DEFAULT_CHECK_TIMEOUT_MS;

    if (data.checkRedisStatus) {
      logger.info("Checking Valkey status");
      if (
        !(await this.runDatastoreCheckWithTimeout(
          "Valkey",
          () => {
            return Redis.checkConnnectionStatus();
          },
          checkTimeoutMs,
        ))
      ) {
        logger.info("Valkey is not connected");
        /*
         * This message is not log-only: StatusAPI passes it straight to
         * sendErrorResponse, so it is the body of GET /api/status/global-cache,
         * /ready and /live. It is the first thing an operator curls when the
         * cache is down, which is why it says what the container actually is.
         */
        throw new DatabaseNotConnectedException("Valkey is not connected");
      }
      logger.info("Valkey is connected");
    }

    if (data.checkPostgresStatus) {
      logger.info("Checking Postgres status");
      if (
        !(await this.runDatastoreCheckWithTimeout(
          "Postgres",
          () => {
            return PostgresAppInstance.checkConnnectionStatus();
          },
          checkTimeoutMs,
        ))
      ) {
        logger.info("Postgres is not connected");
        throw new DatabaseNotConnectedException("Postgres is not connected");
      }
      logger.info("Postgres is connected");
    }

    if (data.checkClickhouseStatus) {
      logger.info("Checking Clickhouse status");
      if (
        !(await this.runDatastoreCheckWithTimeout(
          "Clickhouse",
          () => {
            return ClickhouseAppInstance.checkConnnectionStatus();
          },
          checkTimeoutMs,
        ))
      ) {
        logger.info("Clickhouse is not connected");
        throw new DatabaseNotConnectedException("Clickhouse is not connected");
      }
      logger.info("Clickhouse is connected");
    }
  }

  /**
   * Bounded readiness check helper: runs the datastore checks within a strict
   * wall-clock ceiling (default 3s) so hanging TCP connections never outlive
   * Kubernetes's readinessProbe timeout.
   */
  @CaptureSpan()
  public static async checkReady(data: {
    checkRedisStatus: boolean;
    checkPostgresStatus: boolean;
    checkClickhouseStatus: boolean;
    retryCount?: number | undefined;
    checkTimeoutMs?: number | undefined;
    totalTimeoutMs?: number | undefined;
  }): Promise<void> {
    return await this.checkStatusWithRetry({
      retryCount: data.retryCount ?? 2,
      checkRedisStatus: data.checkRedisStatus,
      checkPostgresStatus: data.checkPostgresStatus,
      checkClickhouseStatus: data.checkClickhouseStatus,
      checkTimeoutMs: data.checkTimeoutMs ?? this.DEFAULT_CHECK_TIMEOUT_MS,
      totalTimeoutMs: data.totalTimeoutMs ?? this.DEFAULT_TOTAL_TIMEOUT_MS,
    });
  }

  /**
   * For readiness checks and the per-datastore checks behind /status/database,
   * /status/analytics-database and /status/global-cache. Never for liveness:
   * StatusAPIOptions explains why liveness must not depend on a datastore.
   *
   * Makes up to retryCount attempts (at least one), a second apart, bounded by
   * `totalTimeoutMs` (default 3s) and `checkTimeoutMs` (default 1.5s) per
   * datastore ping so hanging sockets cannot exceed Kubernetes's readiness
   * probe timeout, then throws the last error. StatusAPI answers non-2xx only
   * when the check throws.
   */
  @CaptureSpan()
  public static async checkStatusWithRetry(data: {
    retryCount: number;
    checkRedisStatus: boolean;
    checkPostgresStatus: boolean;
    checkClickhouseStatus: boolean;
    checkTimeoutMs?: number | undefined;
    totalTimeoutMs?: number | undefined;
  }): Promise<void> {
    // A loop that never ran would report healthy without checking anything.
    const attempts: number = Math.max(data.retryCount, 1);
    const totalTimeoutMs: number = Math.max(
      1,
      data.totalTimeoutMs ?? this.DEFAULT_TOTAL_TIMEOUT_MS,
    );
    const perCheckTimeoutMs: number = Math.max(
      1,
      data.checkTimeoutMs ?? this.DEFAULT_CHECK_TIMEOUT_MS,
    );
    const deadline: number = Date.now() + totalTimeoutMs;
    let lastError: unknown = null;

    for (let attempt: number = 1; attempt <= attempts; attempt++) {
      const remainingMs: number = deadline - Date.now();

      if (attempt > 1 && remainingMs <= 0) {
        break;
      }

      try {
        await this.checkStatus({
          checkRedisStatus: data.checkRedisStatus,
          checkPostgresStatus: data.checkPostgresStatus,
          checkClickhouseStatus: data.checkClickhouseStatus,
          checkTimeoutMs: Math.min(perCheckTimeoutMs, Math.max(1, remainingMs)),
        });
        return;
      } catch (err) {
        lastError = err;
        logger.error(
          `Error checking infrastructure status (attempt ${attempt} of ${attempts})`,
        );
        logger.error(err);

        // Pausing after the last attempt — or past the probe budget — would only delay the failure.
        if (attempt < attempts) {
          const remainingBeforeSleepMs: number = deadline - Date.now();
          if (remainingBeforeSleepMs <= this.RETRY_DELAY_MS) {
            break;
          }
          await Sleep.sleep(this.RETRY_DELAY_MS);
        }
      }
    }

    throw lastError;
  }
}
