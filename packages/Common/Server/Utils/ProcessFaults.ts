import { AppVersion } from "../EnvironmentConfig";
import GracefulShutdown from "./GracefulShutdown";
import logger, { LogAttributes, OPERATOR_NOTICE } from "./Logger";
import ProcessLiveness from "./ProcessLiveness";
import Telemetry from "./Telemetry";
import AppMetrics from "./Telemetry/AppMetrics";
import { inspect } from "util";

/*
 * WHAT A SERVER PROCESS DOES AFTER AN UNCAUGHT EXCEPTION OR A PROMISE
 * REJECTION NOTHING HANDLED (#12922).
 *
 * Process.ts used to log both and carry on. A listener for
 * "uncaughtException" turns off Node's exit after one, and Node says it is
 * not safe to go on after it: the code it interrupted may have left a lock
 * held, a stream half-written or a timer loop that no longer runs. Nothing
 * restarted such a process: /status/live could not fail, and Docker
 * restarts a container only when its process exits.
 *
 * Now an uncaught exception
 *   - is logged on one ERROR line with its stack, the service, its APP_ROLE
 *     and the version;
 *   - starts the graceful shutdown with a 10-second deadline, which finishes
 *     or flushes what it can of the queue jobs, buffers, pools and
 *     telemetry, and the process exits with code 1. Docker (restart: always)
 *     and Kubernetes start it again;
 *   - fails /status/live, and ends the process at once, if it is still
 *     running 5 seconds after that deadline (ProcessLiveness).
 *
 * It keeps the process running, as before, in two cases:
 *   - A connection's error that nothing listened for (ECONNRESET, EPIPE, a
 *     failed DNS lookup or TLS handshake). Node throws it from the socket's
 *     emit, where none of our code was half-way through anything: that
 *     connection is lost, and nothing else. The code base guards its sockets
 *     against exactly this (IRCClient, PinnedSmtpSocket,
 *     PostgresAdminConnection, the probe's NetBIOS resolver), and one that
 *     slipped through was a bug once (EgressGuardPinning.test.ts): a probe
 *     checking a host it could not reach would have restarted at every
 *     check.
 *   - Every uncaught exception, with EXIT_ON_UNCAUGHT_EXCEPTION=false.
 *
 * A rejection nothing handled is logged with its reason's stack (the
 * promise, which was logged too, says only "[object Promise]"), counted,
 * and the process keeps running: it is mostly a promise nobody waited for
 * whose work had ended anyway. EXIT_ON_UNHANDLED_REJECTION=true treats it
 * as an uncaught exception.
 *
 * Both are counted in the process's metrics (AppMetrics) and in the runtime
 * section of the support bundle (Admin Health).
 *
 * Every line written here is an OPERATOR_NOTICE: printed at every LOG_LEVEL
 * but OFF (#12873).
 */

// The graceful shutdown after an uncaught exception ends within this.
export const FAULT_EXIT_DEADLINE_MS: number = 10_000;

/*
 * How long past that deadline the process may still be running before
 * /status/live fails and the process ends at once.
 */
export const FAULT_EXIT_OVERDUE_MS: number = 5_000;

/*
 * A connection's errors, which Node throws from the socket when nothing
 * listens to its "error" event: what the far end, or the network on the
 * way, can cause.
 */
const CONNECTION_ERROR_CODES: ReadonlySet<string> = new Set<string>([
  "ECONNRESET",
  "ECONNREFUSED",
  "ECONNABORTED",
  "EPIPE",
  "ETIMEDOUT",
  "EHOSTUNREACH",
  "EHOSTDOWN",
  "ENETUNREACH",
  "ENETDOWN",
  "ENETRESET",
  "EADDRNOTAVAIL",
  "EAFNOSUPPORT",
  "EPROTO",
  "ENOTFOUND",
  "EAI_AGAIN",
  "ERR_SOCKET_CONNECTION_TIMEOUT",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "CERT_HAS_EXPIRED",
  "CERT_NOT_YET_VALID",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
]);

// OpenSSL's own errors on a TLS connection: ERR_SSL_WRONG_VERSION_NUMBER, say.
const TLS_ERROR_CODE_PREFIX: string = "ERR_SSL_";

// A reason that is not an Error is shown up to this long.
const MAX_REASON_LENGTH: number = 2_000;

const OFF_VALUES: ReadonlySet<string> = new Set<string>([
  "false",
  "0",
  "no",
  "off",
]);
const ON_VALUES: ReadonlySet<string> = new Set<string>([
  "true",
  "1",
  "yes",
  "on",
]);

export type UncaughtExceptionOutcome =
  | "exit"
  | "kept_running"
  | "shutting_down";

// Since this process started, for the support bundle.
export type ProcessFaultCounts = {
  uncaughtExceptionsKeptRunning: number;
  lastUncaughtExceptionAt: string | null;
  unhandledRejections: number;
  lastUnhandledRejectionAt: string | null;
};

export default class ProcessFaults {
  private static installed: boolean = false;
  private static uncaughtExceptionsKeptRunning: number = 0;
  private static lastUncaughtExceptionAt: Date | null = null;
  private static unhandledRejections: number = 0;
  private static lastUnhandledRejectionAt: Date | null = null;
  private static exitStarted: boolean = false;

  // Process.ts calls it once for every server process.
  public static install(): void {
    if (this.installed) {
      return;
    }

    this.installed = true;

    process.on("uncaughtException", (error: unknown) => {
      ProcessFaults.onUncaughtException(error);
    });

    process.on("unhandledRejection", (reason: unknown) => {
      ProcessFaults.onUnhandledRejection(reason);
    });
  }

  public static onUncaughtException(
    error: unknown,
    env: NodeJS.ProcessEnv = process.env,
  ): UncaughtExceptionOutcome {
    this.lastUncaughtExceptionAt = new Date();

    const where: string = this.describeProcess(env);
    const stack: string = this.describe(error);
    const attributes: LogAttributes = {
      ...this.exceptionAttributes(error),
      ...OPERATOR_NOTICE,
    };

    if (this.exitStarted || GracefulShutdown.isInProgress()) {
      this.count("shutting_down");
      logger.error(
        `Uncaught exception in ${where} while it shuts down. The shutdown goes on. ${stack}`,
        attributes,
      );
      return "shutting_down";
    }

    const connectionErrorCode: string | null =
      this.getConnectionErrorCode(error);

    if (connectionErrorCode) {
      this.uncaughtExceptionsKeptRunning++;
      this.count("kept_running");
      logger.error(
        `Uncaught exception in ${where}: a connection's ${connectionErrorCode} error that nothing listened for. It ends that connection only, so the process keeps running. ${stack}`,
        attributes,
      );
      return "kept_running";
    }

    if (!this.exitsOnUncaughtException(env)) {
      this.uncaughtExceptionsKeptRunning++;
      this.count("kept_running");
      logger.error(
        `Uncaught exception in ${where}. EXIT_ON_UNCAUGHT_EXCEPTION=false, so the process keeps running, though what the exception interrupted may be left half-done. ${stack}`,
        attributes,
      );
      return "kept_running";
    }

    this.count("exit");
    logger.error(
      `Uncaught exception in ${where}. Exiting with code 1 so Docker or Kubernetes starts it again, after up to ${FAULT_EXIT_DEADLINE_MS / 1000} s finishing its work and saving its data. Set EXIT_ON_UNCAUGHT_EXCEPTION=false to keep it running instead. ${stack}`,
      attributes,
    );
    this.exit("uncaughtException", "an uncaught exception");
    return "exit";
  }

  public static onUnhandledRejection(
    reason: unknown,
    env: NodeJS.ProcessEnv = process.env,
  ): void {
    this.unhandledRejections++;
    this.lastUnhandledRejectionAt = new Date();

    try {
      AppMetrics.getUnhandledRejectionCounter().add(1);
    } catch {
      // Metrics must never turn a logged rejection into a throw.
    }

    const where: string = this.describeProcess(env);
    const stack: string = this.describe(reason);
    const attributes: LogAttributes = {
      ...this.exceptionAttributes(reason),
      ...OPERATOR_NOTICE,
    };

    if (
      this.exitsOnUnhandledRejection(env) &&
      !this.exitStarted &&
      !GracefulShutdown.isInProgress()
    ) {
      logger.error(
        `Unhandled promise rejection in ${where}. EXIT_ON_UNHANDLED_REJECTION=true, so it exits with code 1, after up to ${FAULT_EXIT_DEADLINE_MS / 1000} s finishing its work and saving its data. ${stack}`,
        attributes,
      );
      this.exit("unhandledRejection", "an unhandled promise rejection");
      return;
    }

    logger.error(
      `Unhandled promise rejection in ${where}. The process keeps running. ${stack}`,
      attributes,
    );
  }

  public static getCounts(): ProcessFaultCounts {
    return {
      uncaughtExceptionsKeptRunning: this.uncaughtExceptionsKeptRunning,
      lastUncaughtExceptionAt: this.lastUncaughtExceptionAt
        ? this.lastUncaughtExceptionAt.toISOString()
        : null,
      unhandledRejections: this.unhandledRejections,
      lastUnhandledRejectionAt: this.lastUnhandledRejectionAt
        ? this.lastUnhandledRejectionAt.toISOString()
        : null,
    };
  }

  /*
   * What was thrown, as the log shows it: an Error's stack (with its cause),
   * anything else as Node would print it, shortened.
   */
  public static describe(value: unknown): string {
    if (this.isErrorLike(value)) {
      const described: string = this.describeError(value);
      const cause: unknown = (value as { cause?: unknown }).cause;

      if (this.isErrorLike(cause)) {
        return `${described}\nCaused by: ${this.describeError(cause)}`;
      }

      return described;
    }

    if (typeof value === "string") {
      return value;
    }

    let described: string;

    try {
      described = inspect(value, { depth: 2, breakLength: Infinity });
    } catch {
      described = String(value);
    }

    return described.length > MAX_REASON_LENGTH
      ? `${described.substring(0, MAX_REASON_LENGTH)}...`
      : described;
  }

  // For tests.
  public static reset(): void {
    this.uncaughtExceptionsKeptRunning = 0;
    this.lastUncaughtExceptionAt = null;
    this.unhandledRejections = 0;
    this.lastUnhandledRejectionAt = null;
    this.exitStarted = false;
  }

  /*
   * The graceful shutdown, bounded by FAULT_EXIT_DEADLINE_MS, then exit 1.
   * Past its deadline by FAULT_EXIT_OVERDUE_MS - when the shutdown's own
   * forced exit did not end the process - /status/live fails and the
   * process ends at once.
   */
  private static exit(signal: string, cause: string): void {
    this.exitStarted = true;
    process.exitCode = 1;

    const overdueAfterMs: number =
      FAULT_EXIT_DEADLINE_MS + FAULT_EXIT_OVERDUE_MS;
    const overdue: ReturnType<typeof setTimeout> = setTimeout(() => {
      ProcessLiveness.markFatal(
        `the process did not exit within ${overdueAfterMs / 1000} s of ${cause}`,
      );
      logger.error(
        `The process did not exit within ${overdueAfterMs / 1000} s of ${cause}. Exiting now.`,
        OPERATOR_NOTICE,
      );
      process.exit(1);
    }, overdueAfterMs);

    // It must not keep an exiting process alive on its own.
    overdue.unref?.();

    GracefulShutdown.shutdown(signal, {
      overallTimeoutMs: FAULT_EXIT_DEADLINE_MS,
      exitCode: 1,
    }).catch((error: unknown) => {
      logger.error(
        `The graceful shutdown after ${cause} failed. Exiting now. ${ProcessFaults.describe(error)}`,
        OPERATOR_NOTICE,
      );
      process.exit(1);
    });
  }

  private static count(outcome: UncaughtExceptionOutcome): void {
    try {
      AppMetrics.getUncaughtExceptionCounter().add(1, { outcome });
    } catch {
      // Metrics must never stop the exit.
    }
  }

  // A lost connection's error code, or null for any other error.
  private static getConnectionErrorCode(error: unknown): string | null {
    const code: unknown = (error as { code?: unknown } | null)?.code;

    if (typeof code !== "string") {
      return null;
    }

    if (
      CONNECTION_ERROR_CODES.has(code) ||
      code.startsWith(TLS_ERROR_CODE_PREFIX)
    ) {
      return code;
    }

    return null;
  }

  private static exitsOnUncaughtException(env: NodeJS.ProcessEnv): boolean {
    const value: string = (env["EXIT_ON_UNCAUGHT_EXCEPTION"] || "")
      .trim()
      .toLowerCase();

    return !OFF_VALUES.has(value);
  }

  private static exitsOnUnhandledRejection(env: NodeJS.ProcessEnv): boolean {
    const value: string = (env["EXIT_ON_UNHANDLED_REJECTION"] || "")
      .trim()
      .toLowerCase();

    return ON_VALUES.has(value);
  }

  // "api (APP_ROLE=worker), version 10.0.5"
  private static describeProcess(env: NodeJS.ProcessEnv): string {
    const service: string = Telemetry.serviceName || "server";
    const role: string = (env["APP_ROLE"] || "").trim();

    return `${service}${role ? ` (APP_ROLE=${role})` : ""}, version ${AppVersion}`;
  }

  // Duck-typed: an Error from another realm (a VM context) is one too.
  private static isErrorLike(value: unknown): value is Error {
    return (
      value instanceof Error ||
      (typeof value === "object" &&
        value !== null &&
        typeof (value as { message?: unknown }).message === "string" &&
        typeof (value as { stack?: unknown }).stack === "string")
    );
  }

  private static describeError(error: Error): string {
    const stack: string =
      typeof error.stack === "string" && error.stack.length > 0
        ? error.stack
        : `${error.name || "Error"}: ${error.message}`;
    const code: unknown = (error as { code?: unknown }).code;

    return typeof code === "string" && !stack.includes(code)
      ? `${stack}\n  code: ${code}`
      : stack;
  }

  // What the log's exporter keeps of an exception, as Logger does for an Error.
  private static exceptionAttributes(value: unknown): LogAttributes {
    if (!this.isErrorLike(value)) {
      return {};
    }

    const stack: string = this.describeError(value);

    return {
      "exception.type": value.name || "Error",
      "exception.stacktrace":
        stack.length > 8000 ? stack.substring(0, 8000) : stack,
    };
  }
}
