import logger from "./Logger";

/*
 * Centralized graceful-shutdown coordinator.
 *
 * Before this existed, each subsystem registered its own
 * process.on("SIGTERM" | "SIGINT") handler independently. The telemetry
 * handler in particular called process.exit(0) as soon as the OTEL SDK
 * flushed, which raced every other handler and — crucially — meant the
 * Postgres / Redis / Clickhouse pools were never drained. Connections were
 * left for the OS socket teardown to reap (and leaked outright on SIGKILL or
 * a network partition).
 *
 * Now every subsystem registers an async cleanup callback here, and this class
 * is the single owner of the signal handlers and of process.exit. Handlers run
 * in ascending priority order (lower first) so we stop accepting new work
 * before tearing down the resources that work depends on:
 *
 *   HttpServer     (10) -> stop accepting new HTTP requests
 *   Workers        (20) -> stop pulling new queue jobs, finish in-flight jobs
 *   BackgroundWork (25) -> finish what those requests and jobs set off and
 *                          did not wait for: a new incident's, alert's or
 *                          episode's create chain, its pages among it
 *                          (CreateChainsInFlight), bounded well inside the
 *                          pods' termination grace period
 *   Buffers        (30) -> flush in-memory write buffers to their datastore
 *   DataStores     (40) -> drain Postgres / Redis / Clickhouse pools
 *   Telemetry      (50) -> flush traces / metrics / logs / profiles last
 *
 * Handlers in the same tier run concurrently. Each handler is bounded by a
 * per-handler timeout, and the whole sequence by an overall deadline, so a
 * single hung handler can never wedge the shutdown.
 */
export enum ShutdownPriority {
  HttpServer = 10,
  Workers = 20,
  /*
   * After Workers, so the jobs that finished there have started every chain
   * they set off; before Buffers and DataStores, which those chains write
   * through.
   */
  BackgroundWork = 25,
  Buffers = 30,
  DataStores = 40,
  Telemetry = 50,
}

export const DEFAULT_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: number = 15_000;
export const DEFAULT_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: number = 45_000;
export const MIN_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: number = 1_000;
export const MAX_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS: number = 120_000;
export const MIN_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: number = 5_000;
export const MAX_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS: number = 300_000;

const INTEGER_ENV_PATTERN: RegExp = /^\d+$/;

function parseClampedShutdownTimeoutMs(data: {
  envVar: string;
  rawValue: string | undefined;
  defaultMs: number;
  minMs: number;
  maxMs: number;
}): number {
  if (data.rawValue === undefined || data.rawValue.trim() === "") {
    return data.defaultMs;
  }

  const trimmed: string = data.rawValue.trim();

  if (!INTEGER_ENV_PATTERN.test(trimmed)) {
    logger.warn(
      `GracefulShutdown: invalid ${data.envVar}="${data.rawValue}" (expected integer milliseconds). Using default ${data.defaultMs}ms.`,
    );
    return data.defaultMs;
  }

  const parsed: number = Number(trimmed);

  if (!Number.isSafeInteger(parsed)) {
    logger.warn(
      `GracefulShutdown: invalid ${data.envVar}="${data.rawValue}". Using default ${data.defaultMs}ms.`,
    );
    return data.defaultMs;
  }

  return Math.min(data.maxMs, Math.max(data.minMs, parsed));
}

export type ShutdownCallback = () => Promise<void> | void;

interface RegisteredShutdownHandler {
  name: string;
  priority: ShutdownPriority;
  callback: ShutdownCallback;
}

export default class GracefulShutdown {
  private static handlers: Array<RegisteredShutdownHandler> = [];
  private static signalListenersInstalled: boolean = false;
  private static isShuttingDown: boolean = false;
  private static started: Promise<void> | null = null;
  private static resolveStarted: (() => void) | null = null;

  /*
   * Whether a graceful shutdown has begun. Work that may otherwise wait a
   * long time - the fan-in writer holding rows ClickHouse refuses - stops
   * waiting and hands its work back, instead of holding the shutdown up
   * until the process is killed with that work in hand.
   */
  public static isInProgress(): boolean {
    return this.isShuttingDown;
  }

  /*
   * Settles when a graceful shutdown begins, before any handler runs (at
   * once if it already has). Never rejects.
   */
  public static whenStarted(): Promise<void> {
    if (this.isShuttingDown) {
      return Promise.resolve();
    }

    if (!this.started) {
      this.started = new Promise<void>((resolve: () => void) => {
        this.resolveStarted = resolve;
      });
    }

    return this.started;
  }

  public static resolveTimeoutsFromEnv(env: NodeJS.ProcessEnv = process.env): {
    perHandlerTimeoutMs: number;
    overallTimeoutMs: number;
  } {
    const overallTimeoutMs: number = parseClampedShutdownTimeoutMs({
      envVar: "GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS",
      rawValue: env["GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS"],
      defaultMs: DEFAULT_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS,
      minMs: MIN_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS,
      maxMs: MAX_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS,
    });

    const rawPerHandlerTimeoutMs: number = parseClampedShutdownTimeoutMs({
      envVar: "GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS",
      rawValue: env["GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS"],
      defaultMs: DEFAULT_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS,
      minMs: MIN_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS,
      maxMs: MAX_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS,
    });

    return {
      perHandlerTimeoutMs: Math.min(rawPerHandlerTimeoutMs, overallTimeoutMs),
      overallTimeoutMs,
    };
  }

  public static reloadTimeoutsFromEnv(env: NodeJS.ProcessEnv = process.env): {
    perHandlerTimeoutMs: number;
    overallTimeoutMs: number;
  } {
    const resolved: {
      perHandlerTimeoutMs: number;
      overallTimeoutMs: number;
    } = this.resolveTimeoutsFromEnv(env);
    this.perHandlerTimeoutMs = resolved.perHandlerTimeoutMs;
    this.overallTimeoutMs = resolved.overallTimeoutMs;
    return resolved;
  }

  public static getPerHandlerTimeoutMs(): number {
    this.ensureTimeoutsLoaded();
    return this.perHandlerTimeoutMs!;
  }

  public static getOverallTimeoutMs(): number {
    this.ensureTimeoutsLoaded();
    return this.overallTimeoutMs!;
  }

  /*
   * How long a single handler may run before we give up on it and move on.
   * Defaults to 15s (configurable via GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS)
   * so worker pods under Kubernetes terminationGracePeriodSeconds: 60 have
   * room to drain in-flight jobs before DB/Redis pools close.
   *
   * Resolved lazily on first read rather than at module load time so loading
   * GracefulShutdown never touches Logger (which participates in the
   * Logger -> Telemetry -> GracefulShutdown import cycle).
   */
  private static perHandlerTimeoutMs: number | null = null;

  /*
   * Hard ceiling for the entire shutdown. Defaults to 45s (configurable via
   * GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS) so we force-exit cleanly ahead of
   * Kubernetes terminationGracePeriodSeconds: 60 instead of getting SIGKILLed.
   */
  private static overallTimeoutMs: number | null = null;

  private static ensureTimeoutsLoaded(): void {
    if (this.perHandlerTimeoutMs !== null && this.overallTimeoutMs !== null) {
      return;
    }

    const resolved: {
      perHandlerTimeoutMs: number;
      overallTimeoutMs: number;
    } = this.resolveTimeoutsFromEnv();

    if (this.perHandlerTimeoutMs === null) {
      this.perHandlerTimeoutMs = resolved.perHandlerTimeoutMs;
    }

    if (this.overallTimeoutMs === null) {
      this.overallTimeoutMs = resolved.overallTimeoutMs;
    }
  }

  /*
   * Register a cleanup callback to run on SIGTERM / SIGINT. Registering by a
   * stable name is idempotent: a repeat registration (e.g. a second connect())
   * replaces the previous callback instead of stacking a duplicate. Callers
   * that own multiple independent resources (e.g. two Clickhouse pools) must
   * therefore pass distinct names.
   */
  public static registerHandler(
    name: string,
    priority: ShutdownPriority,
    callback: ShutdownCallback,
  ): void {
    const existingIndex: number = this.handlers.findIndex(
      (handler: RegisteredShutdownHandler) => {
        return handler.name === name;
      },
    );

    if (existingIndex >= 0) {
      this.handlers[existingIndex] = { name, priority, callback };
    } else {
      this.handlers.push({ name, priority, callback });
    }

    this.installSignalListeners();
  }

  private static installSignalListeners(): void {
    if (this.signalListenersInstalled) {
      return;
    }
    this.signalListenersInstalled = true;

    process.on("SIGTERM", () => {
      void this.shutdown("SIGTERM");
    });
    process.on("SIGINT", () => {
      void this.shutdown("SIGINT");
    });
  }

  public static async shutdown(signal: string): Promise<void> {
    if (this.isShuttingDown) {
      /*
       * A second signal while we're already draining means the operator (or
       * orchestrator) is impatient. Bail out immediately.
       */
      logger.warn(
        `GracefulShutdown: received ${signal} while already shutting down. Forcing exit.`,
      );
      return process.exit(1);
    }

    this.isShuttingDown = true;
    this.resolveStarted?.();
    logger.info(
      `GracefulShutdown: received ${signal}. Draining ${this.handlers.length} handler(s)...`,
    );

    const overallTimeoutMs: number = this.getOverallTimeoutMs();
    const forceExitTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
      logger.error(
        `GracefulShutdown: exceeded ${overallTimeoutMs}ms overall deadline. Forcing exit.`,
      );
      return process.exit(1);
    }, overallTimeoutMs);

    // Don't let this timer keep the event loop alive on its own.
    forceExitTimer.unref();

    /*
     * Run handlers tier by tier; lower priority tiers complete before the
     * next. The next tier is read once the one before has finished, so a
     * handler registered while an earlier tier drains still runs in its own
     * tier: a queue job finishing in the Workers tier may set off this
     * process's first incident create chain, which registers the
     * BackgroundWork handler that waits for it (CreateChainsInFlight).
     */
    let tier: number | undefined = this.getNextTier(undefined);

    while (tier !== undefined) {
      const currentTier: number = tier;
      const handlersInTier: Array<RegisteredShutdownHandler> =
        this.handlers.filter((handler: RegisteredShutdownHandler) => {
          return handler.priority === currentTier;
        });

      // Handlers within a tier are independent, so run them concurrently.
      await Promise.all(
        handlersInTier.map((handler: RegisteredShutdownHandler) => {
          return this.runHandlerWithTimeout(handler);
        }),
      );

      tier = this.getNextTier(currentTier);
    }

    clearTimeout(forceExitTimer);
    logger.info("GracefulShutdown: all handlers complete. Exiting cleanly.");
    return process.exit(0);
  }

  /*
   * The lowest priority of the handlers registered now that comes after
   * `afterTier` (every tier when it is undefined); undefined when none does.
   */
  private static getNextTier(
    afterTier: number | undefined,
  ): number | undefined {
    let next: number | undefined = undefined;

    for (const handler of this.handlers) {
      if (afterTier !== undefined && handler.priority <= afterTier) {
        continue;
      }

      if (next === undefined || handler.priority < next) {
        next = handler.priority;
      }
    }

    return next;
  }

  private static async runHandlerWithTimeout(
    handler: RegisteredShutdownHandler,
  ): Promise<void> {
    logger.debug(`GracefulShutdown: running handler "${handler.name}"...`);

    let timer: ReturnType<typeof setTimeout> | null = null;

    const perHandlerTimeoutMs: number = this.getPerHandlerTimeoutMs();
    const timeout: Promise<void> = new Promise<void>((resolve: () => void) => {
      timer = setTimeout(() => {
        logger.warn(
          `GracefulShutdown: handler "${handler.name}" exceeded ${perHandlerTimeoutMs}ms. Moving on.`,
        );
        return resolve();
      }, perHandlerTimeoutMs);
      timer.unref();
    });

    const run: Promise<void> = (async (): Promise<void> => {
      try {
        await handler.callback();
        logger.debug(`GracefulShutdown: handler "${handler.name}" done.`);
      } catch (err) {
        logger.error(`GracefulShutdown: handler "${handler.name}" failed:`);
        logger.error(err);
      }
    })();

    await Promise.race([run, timeout]);

    if (timer) {
      clearTimeout(timer);
    }
  }
}
