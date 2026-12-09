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
 *
 * The overall deadline is the time the platform gives the process: the Helm
 * chart and the Compose files set GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS from
 * the pod's terminationGracePeriodSeconds (less its preStop sleep) or the
 * service's stop_grace_period, less 5 seconds (#12921). A Workers handler -
 * a queue worker finishing the jobs it runs - may use all of it but what
 * the tiers after it are kept (SHUTDOWN_TIER_RESERVE_MS), so a worker pod
 * given 90 seconds finishes a 60-second job instead of leaving it to run
 * again once its lock runs out. Every other handler keeps the per-handler
 * timeout. The shutdown ends with one line: at INFO when every handler
 * finished, at ERROR with what it abandoned when one did not.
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

/*
 * The least time the shutdown keeps for each tier while an earlier one runs
 * long: what that tier needs once the deadline is near - waiting for the
 * create chains, flushing the buffers, closing the pools, sending the last
 * telemetry. 8 seconds after the Workers tier in all.
 */
export const SHUTDOWN_TIER_RESERVE_MS: Readonly<Record<number, number>> = {
  [ShutdownPriority.BackgroundWork]: 2_000,
  [ShutdownPriority.Buffers]: 3_000,
  [ShutdownPriority.DataStores]: 1_000,
  [ShutdownPriority.Telemetry]: 2_000,
};

/*
 * Kept at the very end, so the last tier is done, and the line saying how
 * the shutdown went is written, before the deadline forces the exit.
 */
export const SHUTDOWN_FINAL_MARGIN_MS: number = 500;

/*
 * The least time a handler is given, however near the deadline (or the
 * per-handler timeout, when that is shorter).
 */
export const MIN_SHUTDOWN_HANDLER_BUDGET_MS: number = 1_000;

const INTEGER_ENV_PATTERN: RegExp = /^\d+$/;

function describeSeconds(ms: number): string {
  return `${(Math.max(0, ms) / 1000).toFixed(1)} s`;
}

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

export interface ShutdownHandlerOptions {
  /*
   * The work the handler still waits for, one entry each - a queue's
   * running jobs, say - for the line that says what the shutdown abandoned
   * when it stops waiting for the handler.
   */
  describeUnfinished?: () => Array<string>;
}

interface RegisteredShutdownHandler {
  name: string;
  priority: ShutdownPriority;
  callback: ShutdownCallback;
  describeUnfinished?: (() => Array<string>) | undefined;
}

/*
 * A shutdown the process starts itself, after an uncaught exception
 * (ProcessFaults, #12922): it finishes and flushes what it can within a
 * shorter deadline than the platform's, then exits with code 1.
 */
export interface ShutdownOptions {
  // Used when shorter than GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS.
  overallTimeoutMs?: number | undefined;
  // What the process exits with once every handler is done; 0 by default.
  exitCode?: number | undefined;
}

export default class GracefulShutdown {
  private static handlers: Array<RegisteredShutdownHandler> = [];
  private static signalListenersInstalled: boolean = false;
  private static isShuttingDown: boolean = false;
  private static started: Promise<void> | null = null;
  private static resolveStarted: (() => void) | null = null;

  // What this shutdown gave up on, and which handlers failed, for its last line.
  private static abandoned: Array<string> = [];
  private static failed: Array<string> = [];

  // The handlers running now, abandoned ones among them.
  private static running: Set<RegisteredShutdownHandler> = new Set();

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
   * Defaults to 15s (configurable via GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS).
   * A Workers handler is not held to it: it may use what is left of the
   * overall deadline but the later tiers' reserve (getHandlerBudgetMs).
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
   * The Helm chart and the Compose files set it from the time they give the
   * process (#12921).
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
    options: ShutdownHandlerOptions = {},
  ): void {
    const existingIndex: number = this.handlers.findIndex(
      (handler: RegisteredShutdownHandler) => {
        return handler.name === name;
      },
    );

    const handler: RegisteredShutdownHandler = {
      name,
      priority,
      callback,
      describeUnfinished: options.describeUnfinished,
    };

    if (existingIndex >= 0) {
      this.handlers[existingIndex] = handler;
    } else {
      this.handlers.push(handler);
    }

    this.installSignalListeners();
  }

  /*
   * Work a handler cut short itself - an HTTP request still running when
   * the server's connections were closed - said in the shutdown's last
   * line, with what the shutdown abandoned.
   */
  public static noteAbandoned(description: string): void {
    if (this.isShuttingDown) {
      this.abandoned.push(description);
    }
  }

  /*
   * How long a handler of this tier, starting now, may run: until the
   * deadline less the time kept for the tiers after it, and, but for the
   * Workers tier, no longer than the per-handler timeout. Never less than
   * MIN_SHUTDOWN_HANDLER_BUDGET_MS, or the per-handler timeout when that is
   * shorter: the deadline itself still ends the process.
   */
  public static getHandlerBudgetMs(data: {
    priority: number;
    now: number;
    deadlineAt: number;
  }): number {
    const perHandlerTimeoutMs: number = this.getPerHandlerTimeoutMs();

    let keptForLaterTiersMs: number = SHUTDOWN_FINAL_MARGIN_MS;

    for (const [tier, reserveMs] of Object.entries(SHUTDOWN_TIER_RESERVE_MS)) {
      if (Number(tier) > data.priority) {
        keptForLaterTiersMs += reserveMs;
      }
    }

    const leftMs: number = data.deadlineAt - keptForLaterTiersMs - data.now;
    const capMs: number =
      data.priority === ShutdownPriority.Workers
        ? Number.POSITIVE_INFINITY
        : perHandlerTimeoutMs;

    return Math.max(
      Math.min(MIN_SHUTDOWN_HANDLER_BUDGET_MS, perHandlerTimeoutMs),
      Math.min(capMs, leftMs),
    );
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

  public static async shutdown(
    signal: string,
    options: ShutdownOptions = {},
  ): Promise<void> {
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
    this.abandoned = [];
    this.failed = [];
    this.running = new Set();
    this.resolveStarted?.();
    logger.info(
      `GracefulShutdown: received ${signal}. Draining ${this.handlers.length} handler(s)...`,
    );

    const overallTimeoutMs: number = Math.min(
      this.getOverallTimeoutMs(),
      options.overallTimeoutMs ?? Number.POSITIVE_INFINITY,
    );
    const startedAt: number = Date.now();
    const deadlineAt: number = startedAt + overallTimeoutMs;
    const forceExitTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
      logger.error(
        `GracefulShutdown: exceeded ${overallTimeoutMs}ms overall deadline. Forcing exit.${this.describeStillRunning()}`,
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

      const budgetMs: number = this.getHandlerBudgetMs({
        priority: currentTier,
        now: Date.now(),
        deadlineAt,
      });

      // Handlers within a tier are independent, so run them concurrently.
      await Promise.all(
        handlersInTier.map((handler: RegisteredShutdownHandler) => {
          return this.runHandlerWithTimeout(handler, budgetMs);
        }),
      );

      tier = this.getNextTier(currentTier);
    }

    const exitCode: number = options.exitCode ?? 0;

    clearTimeout(forceExitTimer);
    this.logHowItWent(Date.now() - startedAt, exitCode);
    return process.exit(exitCode);
  }

  /*
   * The shutdown's last line: at INFO when every handler finished; at ERROR,
   * with the work it abandoned and the handlers that failed, when not - a
   * line Compose's LOG_LEVEL=ERROR still shows.
   */
  private static logHowItWent(tookMs: number, exitCode: number): void {
    if (this.abandoned.length === 0 && this.failed.length === 0) {
      logger.info(
        `GracefulShutdown: all handlers complete in ${describeSeconds(tookMs)}. ${
          exitCode === 0 ? "Exiting cleanly." : `Exiting with code ${exitCode}.`
        }`,
      );
      return;
    }

    const parts: Array<string> = [];

    if (this.abandoned.length > 0) {
      parts.push(`abandoned ${this.abandoned.join("; ")}`);
    }

    if (this.failed.length > 0) {
      parts.push(`failed: ${this.failed.join(", ")}`);
    }

    logger.error(
      `GracefulShutdown: shutdown in ${describeSeconds(tookMs)}; ${parts.join("; ")}. Exiting.`,
    );
  }

  // What a handler still waits for, as `${leadIn}a, b`, or "".
  private static describeUnfinishedOf(
    handler: RegisteredShutdownHandler,
    leadIn: string,
  ): string {
    if (!handler.describeUnfinished) {
      return "";
    }

    try {
      const unfinished: Array<string> = handler.describeUnfinished();

      if (unfinished.length === 0) {
        return "";
      }

      return `${leadIn}${unfinished.join(", ")}`;
    } catch {
      return "";
    }
  }

  // " Still running: a, with x, y; b." for the deadline's line, or "".
  private static describeStillRunning(): string {
    const stillRunning: Array<string> = [...this.running].map(
      (handler: RegisteredShutdownHandler) => {
        return `${handler.name}${this.describeUnfinishedOf(handler, ", with ")}`;
      },
    );

    if (stillRunning.length === 0) {
      return "";
    }

    return ` Still running: ${stillRunning.join("; ")}.`;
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
    budgetMs: number,
  ): Promise<void> {
    logger.debug(`GracefulShutdown: running handler "${handler.name}"...`);

    let timer: ReturnType<typeof setTimeout> | null = null;

    this.running.add(handler);

    const timeout: Promise<void> = new Promise<void>((resolve: () => void) => {
      timer = setTimeout(() => {
        logger.warn(
          `GracefulShutdown: handler "${handler.name}" exceeded ${budgetMs}ms. Moving on.`,
        );
        this.abandoned.push(
          `${handler.name} after ${describeSeconds(budgetMs)}${this.describeUnfinishedOf(handler, ", still running: ")}`,
        );
        return resolve();
      }, budgetMs);
      timer.unref();
    });

    const run: Promise<void> = (async (): Promise<void> => {
      try {
        await handler.callback();
        logger.debug(`GracefulShutdown: handler "${handler.name}" done.`);
      } catch (err) {
        this.failed.push(handler.name);
        logger.error(`GracefulShutdown: handler "${handler.name}" failed:`);
        logger.error(err);
      } finally {
        this.running.delete(handler);
      }
    })();

    await Promise.race([run, timeout]);

    if (timer) {
      clearTimeout(timer);
    }
  }
}
