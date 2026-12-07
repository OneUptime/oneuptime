import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import timers from "timers";
import GracefulShutdown, {
  SHUTDOWN_FINAL_MARGIN_MS,
  SHUTDOWN_TIER_RESERVE_MS,
  ShutdownCallback,
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";

/*
 * The single owner of SIGTERM / SIGINT and of process.exit.
 *
 * Kubernetes gives a terminating pod one SIGTERM and then a hard SIGKILL at
 * the end of terminationGracePeriodSeconds. Everything this coordinator
 * promises has to happen inside that window, and each promise fails in a way
 * that is invisible in the happy path:
 *
 *  - Tier ORDER is what stops us draining the Postgres pool while an HTTP
 *    request is still mid-query. If ordering regresses, shutdown still
 *    "succeeds" -- it just emits connection errors under load.
 *  - Registration is BY NAME and idempotent, because connect() runs more than
 *    once in several services. A duplicate registration would double-close a
 *    pool, and the second close is the one that throws.
 *  - A handler that hangs must NOT hold the sequence. Exceeding the overall
 *    deadline means SIGKILL, i.e. exactly the un-drained teardown this class
 *    exists to prevent.
 *  - A handler that THROWS must not abort the remaining tiers, or one broken
 *    subsystem takes every other subsystem's cleanup down with it.
 *
 * process.exit is stubbed throughout: the real one would take the test runner
 * with it, and the exit CODE is itself part of the contract (0 clean, 1 when
 * we gave up).
 *
 * Common's jest environment is jsdom, whose setTimeout returns a bare number
 * with no unref() -- a browser shim, not a Node timer. The coordinator unrefs
 * its deadline timer so it cannot by itself keep a draining process alive, so
 * the suite swaps in the real Node timers for the duration. (A
 * `@jest-environment node` docblock is not an option here: Common's shared
 * jest.setup.ts touches `window`.)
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
  };
});

interface MutableGracefulShutdown {
  handlers: Array<{ name: string; priority: ShutdownPriority }>;
  isShuttingDown: boolean;
  started: Promise<void> | null;
  resolveStarted: (() => void) | null;
  signalListenersInstalled: boolean;
  perHandlerTimeoutMs: number | null;
  overallTimeoutMs: number | null;
}

type ExitSpy = SpyInstance<(code?: number) => never>;

const internals: MutableGracefulShutdown =
  GracefulShutdown as unknown as MutableGracefulShutdown;

/*
 * The class keeps its registry, its "already draining" latch and its timeouts
 * in private statics that survive between tests. Reset them so each test
 * starts from a freshly booted process, and shrink the timeouts so the
 * deadline tests do not sit for 10s of real time.
 */
const resetCoordinator: (overrides?: {
  perHandlerTimeoutMs?: number;
  overallTimeoutMs?: number;
}) => void = (
  overrides: {
    perHandlerTimeoutMs?: number;
    overallTimeoutMs?: number;
  } = {},
): void => {
  internals.handlers = [];
  internals.isShuttingDown = false;
  internals.started = null;
  internals.resolveStarted = null;
  internals.signalListenersInstalled = false;
  internals.perHandlerTimeoutMs = overrides.perHandlerTimeoutMs ?? 50;
  internals.overallTimeoutMs = overrides.overallTimeoutMs ?? 5_000;
};

const registeredNames: () => Array<string> = (): Array<string> => {
  return internals.handlers.map((handler: { name: string }) => {
    return handler.name;
  });
};

interface Deferred {
  promise: Promise<void>;
  release: () => void;
}

/*
 * A promise the test releases by hand. Lets a handler sit "in flight" for as
 * long as an assertion needs, without leaning on real timers.
 */
const deferred: () => Deferred = (): Deferred => {
  let release: () => void = (): void => {};

  const promise: Promise<void> = new Promise<void>((resolve: () => void) => {
    release = resolve;
  });

  return {
    promise,
    release: (): void => {
      release();
    },
  };
};

describe("GracefulShutdown", () => {
  let exitSpy: ExitSpy;
  let signalListenersBefore: Array<NodeJS.SignalsListener>;
  let jsdomSetTimeout: typeof globalThis.setTimeout;
  let jsdomClearTimeout: typeof globalThis.clearTimeout;

  beforeEach(() => {
    resetCoordinator();

    jsdomSetTimeout = globalThis.setTimeout;
    jsdomClearTimeout = globalThis.clearTimeout;
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
    globalThis.clearTimeout =
      timers.clearTimeout as typeof globalThis.clearTimeout;

    signalListenersBefore = [
      ...process.listeners("SIGTERM"),
      ...process.listeners("SIGINT"),
    ] as Array<NodeJS.SignalsListener>;

    exitSpy = jest.spyOn(process, "exit").mockImplementation((): never => {
      return undefined as never;
    }) as ExitSpy;
  });

  afterEach(() => {
    exitSpy.mockRestore();
    globalThis.setTimeout = jsdomSetTimeout;
    globalThis.clearTimeout = jsdomClearTimeout;

    /*
     * installSignalListeners() attaches to the real process. Without this the
     * listeners accumulate across tests and Node starts warning about a leak.
     */
    for (const signal of ["SIGTERM", "SIGINT"] as const) {
      for (const listener of process.listeners(signal)) {
        if (
          !signalListenersBefore.includes(listener as NodeJS.SignalsListener)
        ) {
          process.removeListener(signal, listener as NodeJS.SignalsListener);
        }
      }
    }
  });

  /*
   * Work that may wait a long time - the fan-in writer holding rows
   * ClickHouse refuses (HOLD, DON'T DROP) - stops waiting once a shutdown
   * begins, and hands its work back, rather than holding the Workers tier
   * until the process is killed with it in hand.
   */
  describe("telling long waits that a shutdown has begun", () => {
    test("isInProgress is false until a shutdown begins", async () => {
      expect(GracefulShutdown.isInProgress()).toBe(false);

      await GracefulShutdown.shutdown("SIGTERM");

      expect(GracefulShutdown.isInProgress()).toBe(true);
    });

    test("whenStarted settles as a shutdown begins, before its first handler runs", async () => {
      let settled: boolean = false;
      void GracefulShutdown.whenStarted().then(() => {
        settled = true;
      });

      let settledWhenTheFirstHandlerRan: boolean | null = null;
      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        async () => {
          // Let the whenStarted reaction run first, as it would in a process.
          await Promise.resolve();
          settledWhenTheFirstHandlerRan = settled;
        },
      );

      await new Promise<void>((resolve: () => void) => {
        timers.setTimeout(resolve, 0);
      });
      expect(settled).toBe(false);

      await GracefulShutdown.shutdown("SIGTERM");

      expect(settled).toBe(true);
      expect(settledWhenTheFirstHandlerRan).toBe(true);
    });

    test("whenStarted settles at once once a shutdown has begun", async () => {
      await GracefulShutdown.shutdown("SIGTERM");

      await expect(GracefulShutdown.whenStarted()).resolves.toBeUndefined();
    });
  });

  describe("registration", () => {
    test("registering the same name twice replaces the callback instead of stacking a duplicate", async () => {
      const stale: ReturnType<typeof jest.fn> = jest.fn();
      const fresh: ReturnType<typeof jest.fn> = jest.fn();

      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        stale as unknown as ShutdownCallback,
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        fresh as unknown as ShutdownCallback,
      );

      expect(registeredNames()).toEqual(["postgres"]);

      await GracefulShutdown.shutdown("SIGTERM");

      // The second connect() owns the live pool; closing the first would throw.
      expect(stale).not.toHaveBeenCalled();
      expect(fresh).toHaveBeenCalledTimes(1);
    });

    test("re-registering under a new priority moves the handler rather than running it in both tiers", async () => {
      const order: Array<string> = [];

      GracefulShutdown.registerHandler(
        "buffers",
        ShutdownPriority.Telemetry,
        (): void => {
          order.push("buffers");
        },
      );
      GracefulShutdown.registerHandler(
        "buffers",
        ShutdownPriority.HttpServer,
        (): void => {
          order.push("buffers");
        },
      );
      GracefulShutdown.registerHandler(
        "telemetry",
        ShutdownPriority.Telemetry,
        (): void => {
          order.push("telemetry");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(order).toEqual(["buffers", "telemetry"]);
    });

    test("distinct names under one priority are kept side by side", () => {
      GracefulShutdown.registerHandler(
        "clickhouse-primary",
        ShutdownPriority.DataStores,
        (): void => {},
      );
      GracefulShutdown.registerHandler(
        "clickhouse-secondary",
        ShutdownPriority.DataStores,
        (): void => {},
      );

      expect(registeredNames()).toEqual([
        "clickhouse-primary",
        "clickhouse-secondary",
      ]);
    });

    test("the first registration installs the signal listeners, and later ones do not stack more", () => {
      const before: number =
        process.listeners("SIGTERM").length +
        process.listeners("SIGINT").length;

      GracefulShutdown.registerHandler("a", ShutdownPriority.Workers, () => {});
      GracefulShutdown.registerHandler("b", ShutdownPriority.Workers, () => {});
      GracefulShutdown.registerHandler("c", ShutdownPriority.Buffers, () => {});

      const after: number =
        process.listeners("SIGTERM").length +
        process.listeners("SIGINT").length;

      /*
       * Exactly one SIGTERM listener and one SIGINT listener, however many
       * subsystems registered.
       */
      expect(after - before).toBe(2);
    });
  });

  describe("ordering", () => {
    test("tiers run lowest priority first, whatever order they registered in", async () => {
      const order: Array<string> = [];

      const record: (name: string) => ShutdownCallback = (
        name: string,
      ): ShutdownCallback => {
        return async (): Promise<void> => {
          await Promise.resolve();
          order.push(name);
        };
      };

      // Deliberately registered back to front.
      GracefulShutdown.registerHandler(
        "telemetry",
        ShutdownPriority.Telemetry,
        record("telemetry"),
      );
      GracefulShutdown.registerHandler(
        "datastores",
        ShutdownPriority.DataStores,
        record("datastores"),
      );
      GracefulShutdown.registerHandler(
        "buffers",
        ShutdownPriority.Buffers,
        record("buffers"),
      );
      GracefulShutdown.registerHandler(
        "create-chains",
        ShutdownPriority.BackgroundWork,
        record("create-chains"),
      );
      GracefulShutdown.registerHandler(
        "workers",
        ShutdownPriority.Workers,
        record("workers"),
      );
      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        record("http"),
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(order).toEqual([
        "http",
        "workers",
        "create-chains",
        "buffers",
        "datastores",
        "telemetry",
      ]);
    });

    /*
     * A queue job that finishes as the workers drain can set off the
     * process's first incident create chain, which registers the wait for it
     * (CreateChainsInFlight) only then. The tiers are read as they come, so
     * that handler still runs in its own tier - after the workers, before
     * the data stores - rather than being skipped because the shutdown
     * listed its tiers before it existed.
     */
    test("a handler registered while an earlier tier drains still runs, in its own tier", async () => {
      const order: Array<string> = [];

      GracefulShutdown.registerHandler(
        "workers",
        ShutdownPriority.Workers,
        (): void => {
          order.push("workers");
          GracefulShutdown.registerHandler(
            "create-chains",
            ShutdownPriority.BackgroundWork,
            (): void => {
              order.push("create-chains");
            },
          );
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          order.push("postgres");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(order).toEqual(["workers", "create-chains", "postgres"]);
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("a handler registered for a tier already past is not run, and runs no tier twice", async () => {
      const order: Array<string> = [];

      GracefulShutdown.registerHandler(
        "buffers",
        ShutdownPriority.Buffers,
        (): void => {
          order.push("buffers");
          GracefulShutdown.registerHandler(
            "late-workers",
            ShutdownPriority.Workers,
            (): void => {
              order.push("late-workers");
            },
          );
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(order).toEqual(["buffers"]);
    });

    test("a later tier does not start until every handler in the previous tier has settled", async () => {
      const events: Array<string> = [];

      const http: Deferred = deferred();

      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        async (): Promise<void> => {
          events.push("http:start");
          await http.promise;
          events.push("http:end");
        },
      );

      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          events.push("postgres");
        },
      );

      const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

      // Let the HTTP handler get going, then confirm the pool is untouched.
      await Promise.resolve();
      expect(events).toEqual(["http:start"]);

      http.release();
      await shuttingDown;

      expect(events).toEqual(["http:start", "http:end", "postgres"]);
    });

    test("handlers in the same tier run concurrently rather than one after the other", async () => {
      const started: Array<string> = [];
      const gate: Deferred = deferred();

      const concurrent: (name: string) => ShutdownCallback = (
        name: string,
      ): ShutdownCallback => {
        return async (): Promise<void> => {
          started.push(name);
          await gate.promise;
        };
      };

      GracefulShutdown.registerHandler(
        "redis",
        ShutdownPriority.DataStores,
        concurrent("redis"),
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        concurrent("postgres"),
      );

      const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

      await Promise.resolve();

      /*
       * Both are in flight while neither has finished -- that is the point of
       * a tier: the 30s budget is shared, not spent serially.
       */
      expect(started).toEqual(["redis", "postgres"]);

      gate.release();
      await shuttingDown;
    });
  });

  describe("failure containment", () => {
    test("a handler that rejects does not stop the tiers that follow it", async () => {
      const drained: Array<string> = [];

      GracefulShutdown.registerHandler(
        "workers",
        ShutdownPriority.Workers,
        async (): Promise<void> => {
          throw new Error("queue consumer was already closed");
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          drained.push("postgres");
        },
      );
      GracefulShutdown.registerHandler(
        "telemetry",
        ShutdownPriority.Telemetry,
        (): void => {
          drained.push("telemetry");
        },
      );

      await expect(
        GracefulShutdown.shutdown("SIGTERM"),
      ).resolves.toBeUndefined();

      expect(drained).toEqual(["postgres", "telemetry"]);
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("a handler that throws synchronously is contained the same way", async () => {
      const drained: Array<string> = [];

      GracefulShutdown.registerHandler(
        "buffers",
        ShutdownPriority.Buffers,
        (): void => {
          throw new Error("flush target unreachable");
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          drained.push("postgres");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(drained).toEqual(["postgres"]);
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("a handler that never settles is abandoned at the per-handler timeout and the rest still drain", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 20 });

      const drained: Array<string> = [];

      GracefulShutdown.registerHandler(
        "wedged",
        ShutdownPriority.Workers,
        (): Promise<void> => {
          // Models a queue consumer waiting on a socket that will never answer.
          return new Promise<void>(() => {});
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          drained.push("postgres");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(drained).toEqual(["postgres"]);
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("shutting down with nothing registered still exits cleanly", async () => {
      await GracefulShutdown.shutdown("SIGTERM");

      expect(exitSpy).toHaveBeenCalledWith(0);
    });
  });

  describe("exit codes", () => {
    test("a clean drain exits 0", async () => {
      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        (): void => {},
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(exitSpy).toHaveBeenCalledTimes(1);
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("a second signal mid-drain force-exits 1 without waiting for the first drain", async () => {
      const http: Deferred = deferred();

      const httpHandler: ReturnType<typeof jest.fn> = jest.fn();

      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        async (): Promise<void> => {
          httpHandler();
          await http.promise;
        },
      );

      const first: Promise<void> = GracefulShutdown.shutdown("SIGTERM");
      await Promise.resolve();

      // The operator hit Ctrl-C again, or the orchestrator escalated.
      await GracefulShutdown.shutdown("SIGINT");

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(httpHandler).toHaveBeenCalledTimes(1);

      http.release();
      await first;
    });

    test("the overall deadline force-exits 1 even though a handler is still running", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 5_000, overallTimeoutMs: 20 });

      const http: Deferred = deferred();

      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        (): Promise<void> => {
          return http.promise;
        },
      );

      const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 60);
      });

      expect(exitSpy).toHaveBeenCalledWith(1);

      http.release();
      await shuttingDown;
    });

    /*
     * #12922: after an uncaught exception the process shuts itself down,
     * finishing and flushing what it can within a shorter deadline than
     * the platform's, and exits 1 so it is restarted.
     */
    test("a shutdown after an uncaught exception exits 1 once its handlers are done", async () => {
      const flushed: Array<string> = [];

      GracefulShutdown.registerHandler(
        "telemetry",
        ShutdownPriority.Telemetry,
        (): void => {
          flushed.push("telemetry");
        },
      );

      jest.mocked(logger.info).mockClear();

      await GracefulShutdown.shutdown("uncaughtException", {
        overallTimeoutMs: 10_000,
        exitCode: 1,
      });

      expect(flushed).toEqual(["telemetry"]);
      expect(exitSpy).toHaveBeenCalledTimes(1);
      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(logger.info).toHaveBeenLastCalledWith(
        expect.stringMatching(
          /^GracefulShutdown: all handlers complete in \d+\.\d s\. Exiting with code 1\.$/,
        ),
      );
    });

    test("its shorter deadline force-exits 1, and a longer one asked for does not extend the platform's", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 5_000, overallTimeoutMs: 5_000 });
      jest.mocked(logger.error).mockClear();

      const http: Deferred = deferred();

      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        (): Promise<void> => {
          return http.promise;
        },
      );

      const shuttingDown: Promise<void> = GracefulShutdown.shutdown(
        "uncaughtException",
        { overallTimeoutMs: 20, exitCode: 1 },
      );

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 60);
      });

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(logger.error).toHaveBeenCalledWith(
        "GracefulShutdown: exceeded 20ms overall deadline. Forcing exit. Still running: http.",
      );

      http.release();
      await shuttingDown;

      resetCoordinator({ perHandlerTimeoutMs: 5_000, overallTimeoutMs: 20 });
      jest.mocked(logger.error).mockClear();

      const slow: Deferred = deferred();

      GracefulShutdown.registerHandler(
        "http",
        ShutdownPriority.HttpServer,
        (): Promise<void> => {
          return slow.promise;
        },
      );

      const second: Promise<void> = GracefulShutdown.shutdown(
        "uncaughtException",
        { overallTimeoutMs: 10_000, exitCode: 1 },
      );

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 60);
      });

      expect(logger.error).toHaveBeenCalledWith(
        "GracefulShutdown: exceeded 20ms overall deadline. Forcing exit. Still running: http.",
      );

      slow.release();
      await second;
    });
  });

  describe("ShutdownPriority", () => {
    test("the tiers are ordered so work stops before the resources that work depends on", () => {
      /*
       * The numbers themselves are load-bearing -- shutdown() sorts on them.
       * Pin the relative order so a renumbering has to be deliberate.
       */
      expect(ShutdownPriority.HttpServer).toBeLessThan(
        ShutdownPriority.Workers,
      );
      /*
       * What requests and jobs set off and did not wait for - a new
       * incident's create chain, its pages among it - is waited for once
       * they have finished, and before what it writes through is closed.
       */
      expect(ShutdownPriority.Workers).toBeLessThan(
        ShutdownPriority.BackgroundWork,
      );
      expect(ShutdownPriority.BackgroundWork).toBeLessThan(
        ShutdownPriority.Buffers,
      );
      expect(ShutdownPriority.Workers).toBeLessThan(ShutdownPriority.Buffers);
      expect(ShutdownPriority.Buffers).toBeLessThan(
        ShutdownPriority.DataStores,
      );
      expect(ShutdownPriority.DataStores).toBeLessThan(
        ShutdownPriority.Telemetry,
      );
    });
  });

  describe("configurable timeouts", () => {
    test("defaults align with Kubernetes 60s terminationGracePeriodSeconds (15s handler, 45s overall)", () => {
      expect(GracefulShutdown.resolveTimeoutsFromEnv({})).toEqual({
        perHandlerTimeoutMs: 15_000,
        overallTimeoutMs: 45_000,
      });
    });

    test("respects valid env overrides and clamps extreme values", () => {
      expect(
        GracefulShutdown.resolveTimeoutsFromEnv({
          GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "20000",
          GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "55000",
        }),
      ).toEqual({
        perHandlerTimeoutMs: 20_000,
        overallTimeoutMs: 55_000,
      });

      // Lower clamps
      expect(
        GracefulShutdown.resolveTimeoutsFromEnv({
          GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "100",
          GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "1000",
        }),
      ).toEqual({
        perHandlerTimeoutMs: 1_000,
        overallTimeoutMs: 5_000,
      });

      // Upper clamps
      expect(
        GracefulShutdown.resolveTimeoutsFromEnv({
          GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "9999999",
          GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "9999999",
        }),
      ).toEqual({
        perHandlerTimeoutMs: 120_000,
        overallTimeoutMs: 300_000,
      });
    });

    test("caps perHandlerTimeoutMs at overallTimeoutMs and falls back on malformed values", () => {
      expect(
        GracefulShutdown.resolveTimeoutsFromEnv({
          GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "40000",
          GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "10000",
        }),
      ).toEqual({
        perHandlerTimeoutMs: 10_000,
        overallTimeoutMs: 10_000,
      });

      expect(
        GracefulShutdown.resolveTimeoutsFromEnv({
          GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "30s",
          GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "abc",
        }),
      ).toEqual({
        perHandlerTimeoutMs: 15_000,
        overallTimeoutMs: 45_000,
      });
    });

    test("reloadTimeoutsFromEnv updates active static timeouts", () => {
      GracefulShutdown.reloadTimeoutsFromEnv({
        GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: "12000",
        GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: "40000",
      });

      expect(GracefulShutdown.getPerHandlerTimeoutMs()).toBe(12_000);
      expect(GracefulShutdown.getOverallTimeoutMs()).toBe(40_000);
    });

    test("resolves timeouts lazily on first read when uninitialized", () => {
      internals.perHandlerTimeoutMs = null;
      internals.overallTimeoutMs = null;

      expect(GracefulShutdown.getPerHandlerTimeoutMs()).toBe(15_000);
      expect(GracefulShutdown.getOverallTimeoutMs()).toBe(45_000);
    });
  });

  /*
   * #12921: a Helm worker pod has 90 seconds "so in-flight BullMQ jobs
   * complete", but worker.close() was given 15 and the process exited by
   * 45, so a longer job was left to run again once its lock ran out. The
   * chart and Compose now set the overall deadline from the time they give
   * the process; the Workers tier may use all of it but what the tiers after
   * it are kept, and the shutdown's last line says what it abandoned.
   */
  describe("a shutdown sized to the time the platform gives it", () => {
    const errorLines: () => Array<string> = (): Array<string> => {
      return jest
        .mocked(logger.error)
        .mock.calls.map((call: Array<unknown>) => {
          return String(call[0]);
        });
    };

    const infoLines: () => Array<string> = (): Array<string> => {
      return jest.mocked(logger.info).mock.calls.map((call: Array<unknown>) => {
        return String(call[0]);
      });
    };

    beforeEach(() => {
      jest.mocked(logger.error).mockClear();
      jest.mocked(logger.info).mockClear();
    });

    test("the tiers after Workers are kept 8 seconds in all, and the last line half a second", () => {
      const keptAfterWorkers: number = Object.entries(SHUTDOWN_TIER_RESERVE_MS)
        .filter(([tier]: [string, number]) => {
          return Number(tier) > ShutdownPriority.Workers;
        })
        .reduce((sum: number, [, ms]: [string, number]) => {
          return sum + ms;
        }, 0);

      expect(keptAfterWorkers).toBe(8_000);
      expect(SHUTDOWN_FINAL_MARGIN_MS).toBe(500);
    });

    test("a worker pod given 90 seconds (an 85-second deadline) gives its queue workers 76 seconds: a 60-second job finishes", () => {
      resetCoordinator({
        perHandlerTimeoutMs: 15_000,
        overallTimeoutMs: 85_000,
      });
      const startedAt: number = 1_000_000;

      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.Workers,
          now: startedAt + 200,
          deadlineAt: startedAt + 85_000,
        }),
      ).toBe(76_300);
    });

    test("every other tier keeps the per-handler timeout, and leaves the tiers after it their time", () => {
      resetCoordinator({
        perHandlerTimeoutMs: 15_000,
        overallTimeoutMs: 45_000,
      });
      const deadlineAt: number = 1_045_000;

      // Far from the deadline: the per-handler timeout.
      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.HttpServer,
          now: 1_000_000,
          deadlineAt,
        }),
      ).toBe(15_000);
      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.Buffers,
          now: 1_000_000,
          deadlineAt,
        }),
      ).toBe(15_000);

      // 7 seconds before it: Buffers may not take what DataStores and Telemetry are kept.
      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.Buffers,
          now: deadlineAt - 7_000,
          deadlineAt,
        }),
      ).toBe(7_000 - 1_000 - 2_000 - 500);

      // The last tier ends half a second before the deadline.
      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.Telemetry,
          now: deadlineAt - 3_000,
          deadlineAt,
        }),
      ).toBe(2_500);
    });

    test("however near the deadline, a handler is given a second, or the per-handler timeout when shorter", () => {
      resetCoordinator({
        perHandlerTimeoutMs: 15_000,
        overallTimeoutMs: 45_000,
      });

      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.Workers,
          now: 2_000_000,
          deadlineAt: 2_000_100,
        }),
      ).toBe(1_000);

      resetCoordinator({ perHandlerTimeoutMs: 300, overallTimeoutMs: 45_000 });

      expect(
        GracefulShutdown.getHandlerBudgetMs({
          priority: ShutdownPriority.DataStores,
          now: 2_000_000,
          deadlineAt: 2_000_100,
        }),
      ).toBe(300);
    });

    test("a queue worker still finishing its job past the per-handler timeout is waited for, and the shutdown says all handlers complete", async () => {
      // 8.8 s: the queue workers may run about 300 ms, the per-handler timeout is 20 ms.
      resetCoordinator({ perHandlerTimeoutMs: 20, overallTimeoutMs: 8_800 });

      const drained: Array<string> = [];

      GracefulShutdown.registerHandler(
        "QueueWorker:Workflow",
        ShutdownPriority.Workers,
        async (): Promise<void> => {
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 100);
          });
          drained.push("job finished");
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          drained.push("postgres");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(drained).toEqual(["job finished", "postgres"]);
      expect(errorLines()).toEqual([]);
      expect(infoLines()).toContainEqual(
        expect.stringMatching(
          /^GracefulShutdown: all handlers complete in \d+\.\d s\. Exiting cleanly\.$/,
        ),
      );
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("a handler of another tier is still held to the per-handler timeout", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 20, overallTimeoutMs: 8_800 });

      GracefulShutdown.registerHandler(
        "slow-buffer",
        ShutdownPriority.Buffers,
        (): Promise<void> => {
          return new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 200);
          });
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(errorLines()).toEqual([
        expect.stringMatching(
          /^GracefulShutdown: shutdown in \d+\.\d s; abandoned slow-buffer after 0\.0 s\. Exiting\.$/,
        ),
      ]);
    });

    test("when it stops waiting for a queue worker, the last line is an ERROR naming the jobs left running", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 20, overallTimeoutMs: 8_700 });

      GracefulShutdown.registerHandler(
        "QueueWorker:Workflow",
        ShutdownPriority.Workers,
        (): Promise<void> => {
          // A job that will not finish in time.
          return new Promise<void>(() => {});
        },
        {
          describeUnfinished: (): Array<string> => {
            return ["Workflow/execute-workflow (job 7f3c2a1b, 61 s in)"];
          },
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(errorLines()).toEqual([
        expect.stringMatching(
          /^GracefulShutdown: shutdown in \d+\.\d s; abandoned QueueWorker:Workflow after 0\.\d s, still running: Workflow\/execute-workflow \(job 7f3c2a1b, 61 s in\)\. Exiting\.$/,
        ),
      ]);
      expect(infoLines()).not.toContainEqual(
        expect.stringContaining("all handlers complete"),
      );
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("work a handler cut short itself, and a handler that failed, are in the last line too", async () => {
      GracefulShutdown.registerHandler(
        "HttpServer",
        ShutdownPriority.HttpServer,
        (): void => {
          GracefulShutdown.noteAbandoned(
            "1 HTTP request(s) still running after 5 s: POST /api/incident",
          );
        },
      );
      GracefulShutdown.registerHandler(
        "postgres",
        ShutdownPriority.DataStores,
        (): void => {
          throw new Error("pool already closed");
        },
      );

      await GracefulShutdown.shutdown("SIGTERM");

      expect(errorLines()).toContainEqual(
        expect.stringMatching(
          /^GracefulShutdown: shutdown in \d+\.\d s; abandoned 1 HTTP request\(s\) still running after 5 s: POST \/api\/incident; failed: postgres\. Exiting\.$/,
        ),
      );
      expect(exitSpy).toHaveBeenCalledWith(0);
    });

    test("work noted outside a shutdown is not kept for the next one", async () => {
      GracefulShutdown.noteAbandoned("a request");

      await GracefulShutdown.shutdown("SIGTERM");

      expect(errorLines()).toEqual([]);
    });

    test("the deadline's forced exit says what was still running", async () => {
      resetCoordinator({ perHandlerTimeoutMs: 5_000, overallTimeoutMs: 20 });

      const job: Deferred = deferred();

      GracefulShutdown.registerHandler(
        "QueueWorker:Worker",
        ShutdownPriority.Workers,
        (): Promise<void> => {
          return job.promise;
        },
        {
          describeUnfinished: (): Array<string> => {
            return ["Worker/send-email (job 12, 3 s in)"];
          },
        },
      );

      const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 60);
      });

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(errorLines()).toContain(
        "GracefulShutdown: exceeded 20ms overall deadline. Forcing exit. Still running: QueueWorker:Worker, with Worker/send-email (job 12, 3 s in).",
      );

      job.release();
      await shuttingDown;
    });
  });
});
