import MigrationProgressLog, {
  formatMigrationDuration,
  MigrationKind,
} from "../../Utils/Database/MigrationProgressLog";
import { DataSource, MigrationInterface, QueryRunner } from "typeorm";

/*
 * WHICH SCHEMA MIGRATION RUNS, AND WHAT IT WAITS FOR (#12884).
 *
 * TypeORM's runner applies the pending migrations in one call and says
 * nothing of each. SchemaMigrationRunner hands its DataSource here first:
 * each migration's up() is wrapped, so a MigrationProgressLog line says
 * when it starts, and when it is done - when TypeORM goes on to the next one,
 * or the run returns, as a migration is committed and recorded only after
 * its up(). Its place is its place among the migrations pending when the run
 * began.
 *
 * Its heartbeat says whether it waits for a lock. Its connection is the
 * migration runner's only one, busy with the migration, so another
 * connection - the app's pool, which PostgresDatabase opens first - reads
 * its session in pg_stat_activity, by the backend pid its query runner
 * holds, and pg_blocking_pids names who holds the lock it waits for: the
 * session left idle in a transaction, the report, the backup. Between two
 * attempts - the runner rolled it back for a lock - the heartbeat says that.
 *
 * up() is put back as it was when the run is over (stop).
 */

export interface PostgresBlockingSession {
  pid: number;
  applicationName: string | null;
  state: string | null;
  transactionAgeInSeconds: number | null;
}

// A migration's session, as pg_stat_activity has it.
export interface PostgresMigrationSession {
  state: string | null;
  waitEventType: string | null;
  blockers: Array<PostgresBlockingSession> | null;
}

/*
 * The migration's session and the sessions holding what it waits for. Read
 * through the app's pool: the migration's own connection is busy with it.
 */
export const MIGRATION_SESSION_QUERY: string = `SELECT a.state,
       a.wait_event_type AS "waitEventType",
       (SELECT json_agg(json_build_object(
                 'pid', b.pid,
                 'applicationName', b.application_name,
                 'state', b.state,
                 'transactionAgeInSeconds',
                 floor(extract(epoch FROM now() - b.xact_start))::int)
               ORDER BY b.xact_start)
          FROM pg_stat_activity b
         WHERE b.pid = ANY(pg_blocking_pids(a.pid))) AS "blockers"
  FROM pg_stat_activity a
 WHERE a.pid = $1`;

// What a name another program gave its session may carry into a log line.
function printableName(name: string | null): string | null {
  if (typeof name !== "string") {
    return null;
  }

  // eslint-disable-next-line no-control-regex
  const printable: string = name.replace(/[\u0000-\u001f\u007f"]/g, "").trim();

  if (!printable) {
    return null;
  }

  return printable.length > 60 ? `${printable.substring(0, 60)}...` : printable;
}

function describeBlockingSession(session: PostgresBlockingSession): string {
  const name: string | null = printableName(session.applicationName);
  const state: string | null = printableName(session.state);
  const parts: Array<string> = [];

  if (name) {
    parts.push(`"${name}"`);
  }

  if (state) {
    parts.push(state);
  }

  if (
    typeof session.transactionAgeInSeconds === "number" &&
    session.transactionAgeInSeconds >= 0
  ) {
    parts.push(
      `in a transaction open ${formatMigrationDuration(
        session.transactionAgeInSeconds * 1000,
      )}`,
    );
  }

  return `pid ${session.pid}${parts.length > 0 ? ` (${parts.join(", ")})` : ""}`;
}

/*
 * The heartbeat's clause for the migration's session: who holds the lock it
 * waits for, if it waits for one.
 */
export function describeMigrationSession(
  session: PostgresMigrationSession | null | undefined,
): string | null {
  if (!session) {
    return null;
  }

  const blockers: Array<PostgresBlockingSession> = Array.isArray(
    session.blockers,
  )
    ? session.blockers.filter((blocker: PostgresBlockingSession): boolean => {
        return Boolean(blocker) && typeof blocker.pid === "number";
      })
    : [];

  if (blockers.length > 0) {
    return `waiting for a lock held by ${describeBlockingSession(
      blockers[0]!,
    )}${
      blockers.length > 1
        ? ` and ${blockers.length - 1} other session${
            blockers.length > 2 ? "s" : ""
          }`
        : ""
    }`;
  }

  if (session.waitEventType === "Lock") {
    return "waiting for a lock";
  }

  return "running, not waiting for a lock";
}

// The name TypeORM knows a migration by.
function nameOf(instance: MigrationInterface): string {
  return (
    instance.name ||
    (instance.constructor && instance.constructor.name) ||
    "(unnamed migration)"
  );
}

// The backend pid of the connection a query runner has, if it has one.
function backendPidOf(queryRunner: QueryRunner): number | null {
  const pid: unknown = (
    queryRunner as unknown as {
      databaseConnection?: { processID?: unknown } | null;
    }
  ).databaseConnection?.processID;

  return typeof pid === "number" && pid > 0 ? pid : null;
}

type UpFunction = (queryRunner: QueryRunner) => Promise<unknown>;

// A migration that starts: its name, and its place among the pending ones.
export interface SchemaMigrationStart {
  name: string;
  index: number | null;
  total: number | null;
}

export default class SchemaMigrationProgress {
  private readonly log: MigrationProgressLog;
  private readonly pendingAtStart: Array<string> | null;
  private readonly observer: DataSource | null;
  private readonly onMigrationStarted:
    | ((migration: SchemaMigrationStart) => void)
    | null;
  private readonly restorers: Array<() => void> = [];
  private readonly startedNames: Array<string> = [];
  private backendPid: number | null = null;
  // The migration whose up() returned: done once TypeORM goes on, or returns.
  private returned: string | null = null;

  public constructor(options: {
    pendingAtStart: Array<string> | null;
    observer?: DataSource | null | undefined;
    heartbeatIntervalInMs?: number | undefined;
    now?: (() => number) | undefined;
    /*
     * Told of each migration as it starts: the run's row every build reads
     * (MigrationRunRecorder, #12883).
     */
    onMigrationStarted?:
      | ((migration: SchemaMigrationStart) => void)
      | undefined;
  }) {
    this.pendingAtStart = options.pendingAtStart;
    this.observer = options.observer || null;
    this.onMigrationStarted = options.onMigrationStarted || null;
    this.log = new MigrationProgressLog({
      kind: MigrationKind.Schema,
      total: options.pendingAtStart ? options.pendingAtStart.length : null,
      describeWait: (): Promise<string | null> => {
        return this.describeWait();
      },
      heartbeatIntervalInMs: options.heartbeatIntervalInMs,
      now: options.now,
    });
  }

  // Follows the migrations of `dataSource`: their up() says how each goes.
  public watch(dataSource: DataSource): this {
    const instances: unknown = (dataSource as { migrations?: unknown })
      .migrations;

    if (!Array.isArray(instances)) {
      return this;
    }

    for (const instance of instances as Array<MigrationInterface>) {
      if (!instance || typeof instance.up !== "function") {
        continue;
      }

      const name: string = nameOf(instance);
      const ownUp: UpFunction | undefined =
        Object.prototype.hasOwnProperty.call(instance, "up")
          ? (instance.up as UpFunction)
          : undefined;
      const up: UpFunction = instance.up as UpFunction;

      const tracked: UpFunction = async (
        queryRunner: QueryRunner,
      ): Promise<unknown> => {
        this.upStarting(name, queryRunner);

        let result: unknown;

        try {
          result = await up.call(instance, queryRunner);
        } catch (error) {
          this.log.interrupted(name);
          throw error;
        }

        this.returned = name;

        return result;
      };

      instance.up = tracked as MigrationInterface["up"];

      this.restorers.push((): void => {
        if ((instance.up as UpFunction) !== tracked) {
          return;
        }

        if (ownUp) {
          instance.up = ownUp as MigrationInterface["up"];
        } else {
          delete (instance as { up?: unknown }).up;
        }
      });
    }

    return this;
  }

  // TypeORM's run returned: the migration it was on is committed.
  public runSucceeded(): void {
    if (this.returned) {
      this.log.finished(this.returned);
      this.returned = null;
    }
  }

  /*
   * TypeORM's run stopped on a lock, and `stillPending` - the first
   * migration still pending, null if unknown - is rolled back, to be tried
   * again. `clause` says what it waits for meanwhile.
   */
  public retrying(stillPending: string | null, clause: string): void {
    // The migration before it was committed: it is no longer pending.
    if (this.returned && stillPending && this.returned !== stillPending) {
      this.log.finished(this.returned);
    }

    this.returned = null;

    if (stillPending) {
      this.log.retrying(stillPending, clause);
    }
  }

  // The run is over: no more lines, and every up() as it was.
  public stop(): void {
    this.log.stop();

    for (const restore of this.restorers.splice(0)) {
      restore();
    }
  }

  private upStarting(name: string, queryRunner: QueryRunner): void {
    // TypeORM starts a migration only once the one before it is committed.
    if (this.returned && this.returned !== name) {
      this.log.finished(this.returned);
    }

    this.returned = null;
    this.backendPid = backendPidOf(queryRunner);

    const index: number | null = this.indexOf(name);

    this.log.started({ name: name, index: index });

    // Never in the migration's way: a listener that throws is not heard.
    try {
      this.onMigrationStarted?.({
        name: name,
        index: index,
        total: this.pendingAtStart ? this.pendingAtStart.length : null,
      });
    } catch {
      // The log line above already said it.
    }
  }

  private indexOf(name: string): number | null {
    if (this.pendingAtStart) {
      const index: number = this.pendingAtStart.indexOf(name);
      return index === -1 ? null : index + 1;
    }

    if (!this.startedNames.includes(name)) {
      this.startedNames.push(name);
    }

    return this.startedNames.indexOf(name) + 1;
  }

  private async describeWait(): Promise<string | null> {
    const observer: DataSource | null = this.observer;
    const pid: number | null = this.backendPid;

    if (!observer || !observer.isInitialized || pid === null) {
      return null;
    }

    const rows: unknown = await observer.query(MIGRATION_SESSION_QUERY, [pid]);

    return describeMigrationSession(
      Array.isArray(rows) ? (rows[0] as PostgresMigrationSession) : null,
    );
  }
}
