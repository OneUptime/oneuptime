import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import ProcessFaults, {
  FAULT_EXIT_DEADLINE_MS,
  FAULT_EXIT_OVERDUE_MS,
} from "../../../Server/Utils/ProcessFaults";
import ProcessLiveness from "../../../Server/Utils/ProcessLiveness";
import AppMetrics from "../../../Server/Utils/Telemetry/AppMetrics";

/*
 * #12922: Process.ts logged an uncaught exception and carried on, in a state
 * Node says is not safe, and nothing restarted the process: /status/live
 * could not fail, and Docker restarts a container only when its process
 * exits. An unhandled rejection was logged as "[object Promise]".
 *
 * ProcessFaults is what Process.ts installs now. These tests call its
 * listeners as Node would; the shutdown they start, and process.exit, are
 * stubbed.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    // As Logger.ts has it (#12873).
    OPERATOR_NOTICE: { "oneuptime.log.notice": true },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    default: {
      isInProgress: jest.fn(() => {
        return false;
      }),
      shutdown: jest.fn(() => {
        return Promise.resolve();
      }),
    },
  };
});

jest.mock("../../../Server/Utils/Telemetry", () => {
  return {
    __esModule: true,
    default: { serviceName: "app" },
  };
});

jest.mock("../../../Server/Utils/Telemetry/AppMetrics", () => {
  const uncaughtExceptions: { add: unknown } = { add: jest.fn() };
  const unhandledRejections: { add: unknown } = { add: jest.fn() };

  return {
    __esModule: true,
    default: {
      getUncaughtExceptionCounter: (): unknown => {
        return uncaughtExceptions;
      },
      getUnhandledRejectionCounter: (): unknown => {
        return unhandledRejections;
      },
    },
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    AppVersion: "10.0.5",
  };
});

type ShutdownMock = Mock<
  (signal: string, options?: Record<string, unknown>) => Promise<void>
>;
type CounterAdd = Mock<
  (value: number, attributes?: Record<string, string>) => void
>;

const errorLog: Mock<(message: unknown, attributes?: unknown) => void> =
  logger.error as unknown as Mock<
    (message: unknown, attributes?: unknown) => void
  >;
const shutdown: ShutdownMock =
  GracefulShutdown.shutdown as unknown as ShutdownMock;
const isInProgress: Mock<() => boolean> =
  GracefulShutdown.isInProgress as unknown as Mock<() => boolean>;
const uncaughtCount: CounterAdd = AppMetrics.getUncaughtExceptionCounter()
  .add as unknown as CounterAdd;
const rejectionCount: CounterAdd = AppMetrics.getUnhandledRejectionCounter()
  .add as unknown as CounterAdd;

/*
 * An error thrown in a timer's callback, as Node hands it to the
 * "uncaughtException" listeners (jest's own would fail the test).
 */
function thrownInATimer(message: string): Error {
  let thrown: Error | null = null;

  setTimeout(() => {
    try {
      throw new TypeError(message);
    } catch (error) {
      thrown = error as Error;
    }
  }, 1_000);

  jest.advanceTimersByTime(1_000);

  return thrown!;
}

function lastErrorLine(): string {
  const calls: Array<Array<unknown>> = errorLog.mock.calls;

  return String(calls[calls.length - 1]![0]);
}

describe("ProcessFaults", () => {
  let exitSpy: SpyInstance<(code?: number) => never>;
  let exitCodeBefore: typeof process.exitCode;

  beforeEach(() => {
    // The exit's overdue timer, among others, never fires on its own.
    jest.useFakeTimers();
    ProcessFaults.reset();
    ProcessLiveness.reset();
    errorLog.mockClear();
    shutdown.mockClear();
    shutdown.mockImplementation(() => {
      return Promise.resolve();
    });
    isInProgress.mockReturnValue(false);
    uncaughtCount.mockClear();
    rejectionCount.mockClear();
    exitCodeBefore = process.exitCode;
    exitSpy = jest.spyOn(process, "exit").mockImplementation((): never => {
      return undefined as never;
    }) as SpyInstance<(code?: number) => never>;
  });

  afterEach(() => {
    jest.clearAllTimers();
    jest.useRealTimers();
    exitSpy.mockRestore();
    // The exit sets the real process's exit code: the test run's own.
    process.exitCode = exitCodeBefore;
  });

  describe("an uncaught exception", () => {
    test("is logged with its stack, the service, its role and the version, and ends the process with code 1 after a 10-second graceful shutdown", () => {
      const error: Error = thrownInATimer(
        "Cannot read properties of undefined (reading 'monitorId')",
      );

      expect(
        ProcessFaults.onUncaughtException(error, { APP_ROLE: "worker" }),
      ).toBe("exit");

      expect(errorLog).toHaveBeenCalledTimes(1);
      expect(lastErrorLine()).toMatch(
        /^Uncaught exception in app \(APP_ROLE=worker\), version 10\.0\.5\. Exiting with code 1 so Docker or Kubernetes starts it again, after up to 10 s finishing its work and saving its data\. Set EXIT_ON_UNCAUGHT_EXCEPTION=false to keep it running instead\. TypeError: Cannot read properties of undefined \(reading 'monitorId'\)\n\s+at /,
      );
      expect(lastErrorLine()).toContain(error.stack!);
      // An OPERATOR_NOTICE: printed at every LOG_LEVEL but OFF (#12873).
      expect(errorLog.mock.calls[0]![1]).toEqual({
        "exception.type": "TypeError",
        "exception.stacktrace": error.stack,
        "oneuptime.log.notice": true,
      });

      expect(shutdown).toHaveBeenCalledTimes(1);
      expect(shutdown).toHaveBeenCalledWith("uncaughtException", {
        overallTimeoutMs: FAULT_EXIT_DEADLINE_MS,
        exitCode: 1,
      });
      expect(FAULT_EXIT_DEADLINE_MS).toBe(10_000);
      expect(process.exitCode).toBe(1);
      expect(uncaughtCount).toHaveBeenCalledWith(1, { outcome: "exit" });
      // Liveness is left alone while the exit runs.
      expect(ProcessLiveness.whyNotLive()).toBeNull();
    });

    test("one that comes while the process exits is logged, and the shutdown goes on", () => {
      ProcessFaults.onUncaughtException(new Error("first"), {});
      shutdown.mockClear();

      expect(ProcessFaults.onUncaughtException(new Error("second"), {})).toBe(
        "shutting_down",
      );
      expect(lastErrorLine()).toMatch(
        /^Uncaught exception in app, version 10\.0\.5 while it shuts down\. The shutdown goes on\. Error: second/,
      );
      expect(shutdown).not.toHaveBeenCalled();
      expect(uncaughtCount).toHaveBeenLastCalledWith(1, {
        outcome: "shutting_down",
      });
    });

    test("one that comes during a shutdown for a signal starts no second one", () => {
      isInProgress.mockReturnValue(true);

      expect(ProcessFaults.onUncaughtException(new Error("late"), {})).toBe(
        "shutting_down",
      );
      expect(shutdown).not.toHaveBeenCalled();
      expect(exitSpy).not.toHaveBeenCalled();
    });

    /*
     * A connection's error that nothing listened for is thrown from the
     * socket's emit: that connection is lost, and nothing else. Exiting
     * would let a host the probe checks, or a client, restart it at will.
     */
    test.each([
      ["ECONNRESET", "read ECONNRESET"],
      ["EPIPE", "write EPIPE"],
      ["ENETUNREACH", "connect ENETUNREACH 2001:db8::1:443 - Local (:::0)"],
      ["EAI_AGAIN", "getaddrinfo EAI_AGAIN status.example.com"],
      ["CERT_HAS_EXPIRED", "certificate has expired"],
      [
        "ERR_SSL_WRONG_VERSION_NUMBER",
        "SSL routines:ssl3_get_record:wrong version number",
      ],
    ])(
      "a connection's %s error keeps the process running",
      (code: string, message: string) => {
        const error: Error & { code?: string } = new Error(message);
        error.code = code;

        expect(ProcessFaults.onUncaughtException(error, {})).toBe(
          "kept_running",
        );
        expect(lastErrorLine()).toContain(
          `a connection's ${code} error that nothing listened for. It ends that connection only, so the process keeps running.`,
        );
        expect(shutdown).not.toHaveBeenCalled();
        expect(process.exitCode).toBe(exitCodeBefore);
        expect(uncaughtCount).toHaveBeenCalledWith(1, {
          outcome: "kept_running",
        });
        expect(ProcessFaults.getCounts().uncaughtExceptionsKeptRunning).toBe(1);
      },
    );

    test("an error that is not a connection's, though it has a code, ends the process", () => {
      const error: Error & { code?: string } = new Error(
        "listen EADDRINUSE: address already in use :::3002",
      );
      error.code = "EADDRINUSE";

      expect(ProcessFaults.onUncaughtException(error, {})).toBe("exit");
      expect(shutdown).toHaveBeenCalledTimes(1);
    });

    test("EXIT_ON_UNCAUGHT_EXCEPTION=false keeps the process running, as before, and says what that risks", () => {
      expect(
        ProcessFaults.onUncaughtException(new Error("boom"), {
          EXIT_ON_UNCAUGHT_EXCEPTION: "false",
        }),
      ).toBe("kept_running");
      expect(lastErrorLine()).toMatch(
        /^Uncaught exception in app, version 10\.0\.5\. EXIT_ON_UNCAUGHT_EXCEPTION=false, so the process keeps running, though what the exception interrupted may be left half-done\. Error: boom/,
      );
      expect(shutdown).not.toHaveBeenCalled();
    });

    test("past the exit's deadline, /status/live fails and the process ends at once", () => {
      // A shutdown whose own forced exit did not end the process.
      shutdown.mockImplementation(() => {
        return new Promise<void>(() => {});
      });

      ProcessFaults.onUncaughtException(new Error("boom"), {});

      jest.advanceTimersByTime(
        FAULT_EXIT_DEADLINE_MS + FAULT_EXIT_OVERDUE_MS - 1,
      );

      expect(ProcessLiveness.whyNotLive()).toBeNull();
      expect(exitSpy).not.toHaveBeenCalled();

      jest.advanceTimersByTime(1);

      expect(ProcessLiveness.whyNotLive()).toBe(
        "the process did not exit within 15 s of an uncaught exception",
      );
      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(lastErrorLine()).toBe(
        "The process did not exit within 15 s of an uncaught exception. Exiting now.",
      );
      expect(errorLog.mock.calls[errorLog.mock.calls.length - 1]![1]).toEqual({
        "oneuptime.log.notice": true,
      });
    });

    test("a graceful shutdown that fails still ends the process", async () => {
      shutdown.mockImplementation(() => {
        return Promise.reject(new Error("handlers are broken"));
      });

      ProcessFaults.onUncaughtException(new Error("boom"), {});
      await Promise.resolve();
      await Promise.resolve();

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(lastErrorLine()).toMatch(
        /^The graceful shutdown after an uncaught exception failed\. Exiting now\. Error: handlers are broken/,
      );
      expect(errorLog.mock.calls[errorLog.mock.calls.length - 1]![1]).toEqual({
        "oneuptime.log.notice": true,
      });
    });
  });

  describe("a promise rejection nothing handled", () => {
    test("is logged with its reason and stack, not the promise, counted, and the process keeps running", () => {
      const reason: Error = thrownInATimer("Query read timeout");

      ProcessFaults.onUnhandledRejection(reason, {});

      expect(errorLog).toHaveBeenCalledTimes(1);
      expect(lastErrorLine()).toMatch(
        /^Unhandled promise rejection in app, version 10\.0\.5\. The process keeps running\. TypeError: Query read timeout\n\s+at /,
      );
      expect(lastErrorLine()).not.toContain("[object Promise]");
      expect(errorLog.mock.calls[0]![1]).toEqual({
        "exception.type": "TypeError",
        "exception.stacktrace": reason.stack,
        "oneuptime.log.notice": true,
      });
      expect(rejectionCount).toHaveBeenCalledWith(1);
      expect(shutdown).not.toHaveBeenCalled();
      expect(process.exitCode).toBe(exitCodeBefore);

      const counts: ReturnType<typeof ProcessFaults.getCounts> =
        ProcessFaults.getCounts();

      expect(counts.unhandledRejections).toBe(1);
      expect(typeof counts.lastUnhandledRejectionAt).toBe("string");
    });

    test("a reason that is not an Error is shown as Node shows it", () => {
      ProcessFaults.onUnhandledRejection(
        { status: 503, body: { message: "Service Unavailable" } },
        {},
      );

      expect(lastErrorLine()).toContain(
        "{ status: 503, body: { message: 'Service Unavailable' } }",
      );
    });

    test("an Error's cause is shown with it", () => {
      const cause: Error & { code?: string } = new Error(
        "connect ECONNREFUSED 10.0.0.7:8123",
      );
      cause.code = "ECONNREFUSED";
      const failed: Error & { cause?: unknown } = new TypeError("fetch failed");
      failed.cause = cause;

      ProcessFaults.onUnhandledRejection(failed, {});

      expect(lastErrorLine()).toContain("TypeError: fetch failed");
      expect(lastErrorLine()).toContain(
        "Caused by: Error: connect ECONNREFUSED 10.0.0.7:8123",
      );
    });

    test("EXIT_ON_UNHANDLED_REJECTION=true ends the process as an uncaught exception does", () => {
      ProcessFaults.onUnhandledRejection(new Error("not awaited"), {
        EXIT_ON_UNHANDLED_REJECTION: "true",
      });

      expect(lastErrorLine()).toMatch(
        /^Unhandled promise rejection in app, version 10\.0\.5\. EXIT_ON_UNHANDLED_REJECTION=true, so it exits with code 1/,
      );
      expect(shutdown).toHaveBeenCalledWith("unhandledRejection", {
        overallTimeoutMs: FAULT_EXIT_DEADLINE_MS,
        exitCode: 1,
      });
    });
  });

  test("install adds one listener for each, however often it is called", () => {
    const uncaughtBefore: number = process.listenerCount("uncaughtException");
    const rejectionBefore: number = process.listenerCount("unhandledRejection");

    try {
      ProcessFaults.install();
      ProcessFaults.install();

      expect(process.listenerCount("uncaughtException")).toBe(
        uncaughtBefore + 1,
      );
      expect(process.listenerCount("unhandledRejection")).toBe(
        rejectionBefore + 1,
      );
    } finally {
      const uncaughtListeners: Array<NodeJS.UncaughtExceptionListener> =
        process.listeners("uncaughtException");
      const rejectionListeners: Array<NodeJS.UnhandledRejectionListener> =
        process.listeners("unhandledRejection");

      process.removeListener(
        "uncaughtException",
        uncaughtListeners[uncaughtListeners.length - 1]!,
      );
      process.removeListener(
        "unhandledRejection",
        rejectionListeners[rejectionListeners.length - 1]!,
      );
    }
  });
});
