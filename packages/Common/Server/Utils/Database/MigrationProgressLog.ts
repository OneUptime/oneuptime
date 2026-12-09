import logger, { OPERATOR_NOTICE } from "../Logger";

/*
 * WHAT A MIGRATION IS DOING, SAID AT EVERY LOG_LEVEL (#12884).
 *
 * An upgrade applies the pending schema migrations, then the data
 * migrations, then the startup migrations, and the app answers nothing
 * meanwhile. Their progress lines were info and debug, which LOG_LEVEL=ERROR
 * - what config.example.env shipped until #12762, and what the Docker
 * Compose installs made before then keep - printed nowhere. An upgrade that
 * took ten minutes said nothing until it failed, and an operator who could
 * not tell busy from hung restarted the app: that rolls the migration in
 * progress back, and the next start runs it again from the start.
 *
 * So each migration says, as an OPERATOR_NOTICE (printed at every LOG_LEVEL
 * but OFF):
 *
 *   Applying schema migration AddFooIndex1809230000000 (3 of 12).
 *   Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: waiting for a lock held by pid 4321 ("psql", idle in transaction, in a transaction open 12m00s).
 *   Applied schema migration AddFooIndex1809230000000 (3 of 12) in 4m42s.
 *
 * one line when it starts, one when it is done, and one every 30 seconds
 * while it runs longer, saying whether it waits for a lock when its runner
 * can tell (describeWait). Nothing more while none is pending, so an install
 * in steady state logs no more than before. `npm run doctor` finds a
 * migration in progress in these lines (Scripts/Install/MigrationProgress.js
 * reads them): their words are kept in step with it. While the App starts,
 * /status/ready names it too, with how long it has run (getInProgress,
 * #12924).
 *
 * Nothing here throws, or holds a migration up: the heartbeat is a timer
 * that does not keep the process alive, and a describeWait that fails or
 * hangs only leaves its clause out.
 */

// How often a migration that runs long says it still runs.
export const MIGRATION_HEARTBEAT_INTERVAL_MS: number = 30 * 1000;

// How long a heartbeat waits for describeWait before it speaks without it.
const DESCRIBE_WAIT_TIMEOUT_MS: number = 5 * 1000;

export enum MigrationKind {
  Schema = "schema migration",
  Data = "data migration",
  Startup = "startup migration",
}

/*
 * Whether the migration running waits for a lock, as a clause of its
 * heartbeat: "waiting for a lock held by pid 4321 (...)", "running, not
 * waiting for a lock". Null when it cannot be told.
 */
export type MigrationWaitDescriber = () => Promise<string | null>;

/*
 * The migration a process applies now, and for how long: what /status/ready
 * says while the App starts (BootStatus, #12924).
 */
export interface MigrationInProgress {
  kind: MigrationKind;
  name: string;
  // " (3 of 12)", as its lines say it; "" when its place is not known.
  place: string;
  // When its first attempt started.
  since: Date;
  runningForMs: number;
}

interface CurrentMigration {
  name: string;
  // 1-based, among the migrations of this run; null when unknown.
  index: number | null;
  // When its first attempt started (ms since the epoch).
  startedAt: number;
  attempts: number;
  // An attempt runs now: describeWait can look at it.
  isRunning: boolean;
  // Between two attempts, what it waits for (see retrying).
  retryClause: string | null;
}

// A duration as people read it: 850ms, 45s, 4m30s, 1h02m.
export function formatMigrationDuration(durationInMs: number): string {
  if (durationInMs < 1000) {
    return `${Math.max(0, Math.round(durationInMs))}ms`;
  }

  const totalSeconds: number = Math.round(durationInMs / 1000);

  if (totalSeconds < 60) {
    return `${totalSeconds}s`;
  }

  const totalMinutes: number = Math.floor(totalSeconds / 60);

  if (totalMinutes < 60) {
    return `${totalMinutes}m${String(totalSeconds % 60).padStart(2, "0")}s`;
  }

  return `${Math.floor(totalMinutes / 60)}h${String(totalMinutes % 60).padStart(
    2,
    "0",
  )}m`;
}

/*
 * Data and startup migrations write through the app's own pool, whose
 * statements give up a lock after DATABASE_LOCK_TIMEOUT_MS (3 s): one never
 * waits long for a lock - it fails instead, and its runner says so. Their
 * heartbeat says as much. Nothing when that bound is off (0).
 */
export function boundedLockWaitDescriber(
  lockTimeoutInMs: number,
): MigrationWaitDescriber | undefined {
  if (!(lockTimeoutInMs > 0)) {
    return undefined;
  }

  const clause: string = `not held up by a lock: none of its statements waits more than ${formatMigrationDuration(
    lockTimeoutInMs,
  )} for one`;

  return async (): Promise<string | null> => {
    return clause;
  };
}

export default class MigrationProgressLog {
  /*
   * The logs whose migration runs now, in the order their last attempt
   * started: the last is the one getInProgress names.
   */
  private static applying: Array<MigrationProgressLog> = [];

  private current: CurrentMigration | null = null;
  private heartbeat: ReturnType<typeof setTimeout> | null = null;
  private isBeating: boolean = false;
  private readonly kind: MigrationKind;
  private readonly total: number | null;
  private readonly describeWait: MigrationWaitDescriber | null;
  private readonly heartbeatIntervalInMs: number;
  private readonly now: () => number;

  public constructor(options: {
    kind: MigrationKind;
    // How many migrations this run applies; null when unknown.
    total: number | null;
    describeWait?: MigrationWaitDescriber | undefined;
    heartbeatIntervalInMs?: number | undefined;
    now?: (() => number) | undefined;
  }) {
    this.kind = options.kind;
    this.total =
      typeof options.total === "number" && options.total > 0
        ? options.total
        : null;
    this.describeWait = options.describeWait || null;
    this.heartbeatIntervalInMs =
      options.heartbeatIntervalInMs || MIGRATION_HEARTBEAT_INTERVAL_MS;
    this.now =
      options.now ||
      ((): number => {
        return Date.now();
      });
  }

  /*
   * The migration this process applies now, whichever runner applies it,
   * and how long it has run, from its first attempt: what /status/ready
   * names while the App starts, instead of the PostgreSQL connect the
   * schema migrations run in (BootStatus, #12924). Of two runners at once,
   * the migration whose attempt started last. Null while none runs.
   */
  public static getInProgress(): MigrationInProgress | null {
    for (let i: number = this.applying.length - 1; i >= 0; i--) {
      const log: MigrationProgressLog | undefined = this.applying[i];
      const current: CurrentMigration | null = log ? log.current : null;

      if (!log || !current) {
        continue;
      }

      return {
        kind: log.kind,
        name: current.name,
        place: log.placeOf(current.index),
        since: new Date(current.startedAt),
        runningForMs: Math.max(0, log.now() - current.startedAt),
      };
    }

    return null;
  }

  /*
   * Runs one migration, saying when it starts, while it runs long, and when
   * it is done. One that throws says nothing more here: its runner logs the
   * failure.
   */
  public async track<T>(
    migration: { name: string; index: number | null },
    run: () => Promise<T>,
  ): Promise<T> {
    this.started(migration);

    let result: T;

    try {
      result = await run();
    } catch (error) {
      this.stop();
      throw error;
    }

    this.finished(migration.name);

    return result;
  }

  // An attempt of a migration starts: its first, or another of the one running.
  public started(migration: { name: string; index: number | null }): void {
    try {
      this.release();
      MigrationProgressLog.applying.push(this);

      const current: CurrentMigration | null = this.current;

      if (current && current.name === migration.name) {
        current.attempts++;
        current.isRunning = true;
        current.retryClause = null;

        // The heartbeat goes on saying it is there; at DEBUG, each attempt too.
        logger.debug(
          `Applying ${this.kind} ${migration.name}${this.placeOf(
            current.index,
          )} again (attempt ${current.attempts}).`,
        );
        return;
      }

      this.current = {
        name: migration.name,
        index: migration.index,
        startedAt: this.now(),
        attempts: 1,
        isRunning: true,
        retryClause: null,
      };

      this.say(
        `Applying ${this.kind} ${migration.name}${this.placeOf(
          migration.index,
        )}.`,
      );
      this.scheduleHeartbeat();
    } catch {
      // Saying how a migration goes is never worth the migration.
    }
  }

  // A migration is done: how long it took, from its first attempt.
  public finished(name: string): void {
    try {
      const current: CurrentMigration | null =
        this.current && this.current.name === name ? this.current : null;

      this.say(
        `Applied ${this.kind} ${name}${
          current
            ? `${this.placeOf(current.index)} in ${formatMigrationDuration(
                this.now() - current.startedAt,
              )}`
            : ""
        }.`,
      );

      if (current) {
        this.current = null;
        this.clearHeartbeat();
        this.release();
      }
    } catch {
      // Saying how a migration goes is never worth the migration.
    }
  }

  /*
   * An attempt of the migration running failed. Its runner says next
   * whether it tries again (retrying) or gives up (stop).
   */
  public interrupted(name: string): void {
    if (this.current && this.current.name === name) {
      this.current.isRunning = false;
    }
  }

  /*
   * Its runner rolled the migration back to try it again: `clause` is what
   * it waits for meanwhile, for the heartbeat ("waiting for a lock ...").
   */
  public retrying(name: string, clause: string): void {
    if (this.current && this.current.name === name) {
      this.current.isRunning = false;
      this.current.retryClause = clause;
    }
  }

  // The runner gave up, or is done: no more heartbeats.
  public stop(): void {
    this.current = null;
    this.clearHeartbeat();
    this.release();
  }

  // The migration this run is on, if one is.
  public getCurrentName(): string | null {
    return this.current ? this.current.name : null;
  }

  // No migration of this log runs now: none for getInProgress either.
  private release(): void {
    const at: number = MigrationProgressLog.applying.indexOf(this);

    if (at !== -1) {
      MigrationProgressLog.applying.splice(at, 1);
    }
  }

  private placeOf(index: number | null): string {
    if (index === null || !(index > 0)) {
      return "";
    }

    return this.total !== null ? ` (${index} of ${this.total})` : ` (${index})`;
  }

  private say(line: string): void {
    logger.info(line, OPERATOR_NOTICE);
  }

  private scheduleHeartbeat(): void {
    this.clearHeartbeat();

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      void this.beat();
    }, this.heartbeatIntervalInMs);

    // A heartbeat never keeps the process alive.
    if (typeof (timer as { unref?: () => void }).unref === "function") {
      (timer as { unref: () => void }).unref();
    }

    this.heartbeat = timer;
  }

  private clearHeartbeat(): void {
    if (this.heartbeat) {
      clearTimeout(this.heartbeat);
      this.heartbeat = null;
    }
  }

  private async beat(): Promise<void> {
    const current: CurrentMigration | null = this.current;

    if (!current) {
      return;
    }

    // The next beat is set now, so a slow describeWait never stretches the gap.
    this.scheduleHeartbeat();

    if (this.isBeating) {
      return;
    }

    this.isBeating = true;

    try {
      const clause: string | null = current.isRunning
        ? await this.describeWaitWithin()
        : current.retryClause;

      // It was done while the wait was being described: its own line said so.
      if (this.current !== current) {
        return;
      }

      this.say(
        `Still applying ${this.kind} ${current.name}${this.placeOf(
          current.index,
        )}, ${formatMigrationDuration(this.now() - current.startedAt)} so far${
          clause ? `: ${clause}` : ""
        }.`,
      );
    } catch {
      // Saying how a migration goes is never worth the migration.
    } finally {
      this.isBeating = false;
    }
  }

  private async describeWaitWithin(): Promise<string | null> {
    const describeWait: MigrationWaitDescriber | null = this.describeWait;

    if (!describeWait) {
      return null;
    }

    let timeout: ReturnType<typeof setTimeout> | null = null;

    try {
      return await Promise.race([
        describeWait().catch((): null => {
          return null;
        }),
        new Promise<null>((resolve: (value: null) => void): void => {
          timeout = setTimeout((): void => {
            resolve(null);
          }, DESCRIBE_WAIT_TIMEOUT_MS);

          if (typeof (timeout as { unref?: () => void }).unref === "function") {
            (timeout as { unref: () => void }).unref();
          }
        }),
      ]);
    } finally {
      if (timeout) {
        clearTimeout(timeout);
      }
    }
  }
}
