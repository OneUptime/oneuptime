import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";

/*
 * WHEN EACH PROJECT'S DATA LAST ARRIVED, FOR THE SECURITY PIPELINE (#12148).
 *
 * The "Your logs" scan, the telemetry scan, the forwarding to SIEMs and the
 * threat intel matching each read what arrived for a project since their
 * last turn. Their crons used to line up every project with something
 * enabled every minute, whether or not anything had arrived; each turn then
 * read its sources in Postgres, asked ClickHouse for an empty window and
 * wrote its cursor back. Now a cron lines up a project only when something
 * arrived after what its turns read through (isTurnDue).
 *
 * Every insert into a table those pipelines read stamps its projects here,
 * in Valkey: a sorted set per table, each project's score the time (ms) of
 * its latest insert, raised with ZADD GT so a stamp never moves back. The
 * stamps are gathered in memory and written at most once a second by each
 * process, in one round trip. They are written where the rows are known to
 * be stored: after an insert of the rows (AnalyticsDatabaseService), and on
 * a worker that posts its rows to the telemetry-writer tier, once the tier
 * says they are stored (TelemetryWriterClient).
 *
 * A project with no stamp has had nothing inserted since the set began: the
 * set's SINCE key, written once with it and kept as long as it is. When the
 * stamps cannot be read - Valkey not answering, a set not yet begun - every
 * project is lined up, as before. A stamp that was lost (a process that died
 * holding it, Valkey out for a moment) costs a delay, never data: a turn
 * reads from its own cursor, however late it comes, and each project still
 * has a turn every SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS.
 */

// The tables whose inserts are stamped: what the four pipelines read.
export const SECURITY_DATA_ARRIVAL_TABLES: ReadonlySet<string> =
  new Set<string>([
    AnalyticsTableName.Log,
    AnalyticsTableName.Span,
    AnalyticsTableName.NetworkFlow,
    AnalyticsTableName.AuditLog,
    AnalyticsTableName.RumSession,
    AnalyticsTableName.SecurityEvent,
  ]);

/*
 * How often a project has a turn with nothing new: the turn that would
 * notice a stamp that never came, keeps "Checked ... ago" recent, and
 * keeps a cursor from falling far behind.
 */
export const SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS: number = 5 * 60 * 1000;

/*
 * How far past a project's latest arrival its turns must have read before
 * it is left out of line: room for clocks a little apart and for a stamp
 * still on its way.
 */
export const SECURITY_DATA_ARRIVAL_MARGIN_IN_MS: number = 60 * 1000;

// How long the stamps are kept after the last insert of their table.
export const SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS: number = 2 * 24 * 60 * 60;

// How long a process gathers stamps before it writes them.
export const SECURITY_DATA_ARRIVALS_FLUSH_DELAY_IN_MS: number = 1000;

// The projects one command stamps, or reads.
export const SECURITY_DATA_ARRIVALS_CHUNK_SIZE: number = 1000;

// The most projects a process holds unwritten for one table.
export const SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE: number = 50000;

// What a cron reads of a table's stamps.
export interface SecurityDataArrivalsRead {
  // When the stamps began (ms): a project with none had nothing inserted since.
  since: number;
  // A project's latest insert (ms): its stamp, or `since` when it has none.
  arrivedAt(projectId: string): number;
}

export default class SecurityDataArrivals {
  // The keys' start; a test sets its own.
  public static keyPrefix: string = "security-data-arrivals:";

  private static pending: Map<string, Set<string>> = new Map();
  private static flushTimer: ReturnType<typeof setTimeout> | null = null;
  private static isShutdownRegistered: boolean = false;

  public static keyOf(tableName: string): string {
    return `${this.keyPrefix}${tableName}`;
  }

  public static sinceKeyOf(tableName: string): string {
    return `${this.keyOf(tableName)}:since`;
  }

  /*
   * Stamps the projects of rows just stored in a table, if the security
   * pipeline reads it. Free for any other table, and never throws.
   */
  public static recordRows(
    tableName: string,
    rows: Array<JSONObject> | null | undefined,
  ): void {
    if (!rows || rows.length === 0 || !this.isStamped(tableName)) {
      return;
    }

    try {
      let lastProjectId: string | null = null;
      const projectIds: Array<string> = [];

      for (const row of rows) {
        const projectId: JSONValue | undefined = row?.["projectId"];

        // Rows of one insert are mostly one project's, one after another.
        if (typeof projectId !== "string" || projectId === lastProjectId) {
          continue;
        }

        lastProjectId = projectId;
        projectIds.push(projectId);
      }

      this.recordProjects(tableName, projectIds);
    } catch (error) {
      logger.debug(
        `SecurityDataArrivals: could not stamp ${tableName}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  // Stamps these projects in a table, if the security pipeline reads it. Never throws.
  public static recordProjects(
    tableName: string,
    projectIds: Array<string | null | undefined>,
  ): void {
    if (projectIds.length === 0 || !this.isStamped(tableName)) {
      return;
    }

    let pending: Set<string> | undefined = this.pending.get(tableName);

    for (const projectId of projectIds) {
      if (!projectId) {
        continue;
      }

      if (!pending) {
        pending = new Set<string>();
        this.pending.set(tableName, pending);
      }

      if (pending.size >= SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE) {
        // Valkey far behind: the rest wait for their projects' idle turn.
        break;
      }

      pending.add(projectId);
    }

    if (pending && pending.size > 0) {
      this.registerShutdownOnce();
      this.scheduleFlush();
    }
  }

  /*
   * Writes the stamps gathered: each table's projects at this time, never
   * moving one back, and the table's SINCE if it has none, in one round
   * trip. Stamps that cannot be written are dropped - Valkey not
   * answering - and logged.
   */
  public static async flush(now: number = Date.now()): Promise<void> {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.pending.size === 0) {
      return;
    }

    const toWrite: Map<string, Set<string>> = this.pending;
    this.pending = new Map();

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
    const stampedAt: string = String(now);

    for (const [tableName, projectIds] of toWrite) {
      const key: string = this.keyOf(tableName);
      const sinceKey: string = this.sinceKeyOf(tableName);
      const ids: Array<string> = Array.from(projectIds);

      // Before the stamps, so a set never holds a stamp older than its SINCE.
      pipeline.set(sinceKey, stampedAt, "NX");

      for (
        let start: number = 0;
        start < ids.length;
        start += SECURITY_DATA_ARRIVALS_CHUNK_SIZE
      ) {
        const scoresAndMembers: Array<string> = [];

        for (const projectId of ids.slice(
          start,
          start + SECURITY_DATA_ARRIVALS_CHUNK_SIZE,
        )) {
          scoresAndMembers.push(stampedAt, projectId);
        }

        // GT: a stamp written late never moves a project's back.
        pipeline.zadd(key, "GT", ...scoresAndMembers);
      }

      pipeline.expire(key, SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS);
      pipeline.expire(sinceKey, SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS);
    }

    try {
      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();
      const failed: [Error | null, unknown] | undefined = (results || []).find(
        (result: [Error | null, unknown]): boolean => {
          return Boolean(result[0]);
        },
      );

      if (failed) {
        throw failed[0];
      }
    } catch (error) {
      logger.warn(
        `SecurityDataArrivals: could not write the arrival stamps of ${toWrite.size} table(s); their projects wait for their idle turn: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  /*
   * A table's stamps of these projects, in one round trip. Null when they
   * cannot be read, or the table's stamps have not begun - or were lost, the
   * start kept without them (a key evicted): every project is then due.
   */
  public static async read(
    tableName: string,
    projectIds: Array<string>,
  ): Promise<SecurityDataArrivalsRead | null> {
    const client: ClientType | null = Redis.getClient();

    if (!this.isStamped(tableName) || !client || !Redis.isConnected()) {
      return null;
    }

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
      const chunks: Array<Array<string>> = [];

      pipeline.get(this.sinceKeyOf(tableName));
      pipeline.exists(this.keyOf(tableName));

      for (
        let start: number = 0;
        start < projectIds.length;
        start += SECURITY_DATA_ARRIVALS_CHUNK_SIZE
      ) {
        const chunk: Array<string> = projectIds.slice(
          start,
          start + SECURITY_DATA_ARRIVALS_CHUNK_SIZE,
        );

        chunks.push(chunk);
        pipeline.zmscore(this.keyOf(tableName), ...chunk);
      }

      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      if (!results) {
        return null;
      }

      for (const [error] of results) {
        if (error) {
          throw error;
        }
      }

      const since: number = Number(results[0]?.[1]);

      if (!results[0]?.[1] || !Number.isFinite(since)) {
        // The stamps have not begun, or began again: nothing can be left out.
        return null;
      }

      if (Number(results[1]?.[1]) !== 1) {
        // The start without the stamps: they were lost, and so is what they said.
        return null;
      }

      const stamps: Map<string, number> = new Map<string, number>();

      chunks.forEach((chunk: Array<string>, index: number): void => {
        const scores: unknown = results[index + 2]?.[1];

        if (!Array.isArray(scores)) {
          return;
        }

        chunk.forEach((projectId: string, at: number): void => {
          const score: number = Number(scores[at]);

          if (scores[at] !== null && Number.isFinite(score)) {
            stamps.set(projectId, score);
          }
        });
      });

      return {
        since,
        arrivedAt: (projectId: string): number => {
          return Math.max(since, stamps.get(projectId) ?? since);
        },
      };
    } catch (error) {
      logger.warn(
        `SecurityDataArrivals: could not read the arrival stamps of ${tableName}; every project is due: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return null;
    }
  }

  /*
   * Whether a project's turn has something to read: something arrived later
   * than SECURITY_DATA_ARRIVAL_MARGIN_IN_MS before what its turns read
   * through. Due as well when that cannot be told - the stamps unknown, a
   * source not read yet, a turn never run - and when its last turn is
   * SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS old.
   */
  public static isTurnDue(data: {
    arrivals: SecurityDataArrivalsRead | null;
    projectId: string;
    // What its turns read through: arrivals up to this are read.
    readThrough: Date | null;
    // When its last turn ran.
    lastTurnAt: Date | null;
    now: Date;
  }): boolean {
    if (!data.arrivals || !data.readThrough || !data.lastTurnAt) {
      return true;
    }

    if (
      data.now.getTime() - data.lastTurnAt.getTime() >=
      SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS
    ) {
      return true;
    }

    return (
      data.arrivals.arrivedAt(data.projectId) >
      data.readThrough.getTime() - SECURITY_DATA_ARRIVAL_MARGIN_IN_MS
    );
  }

  // Whether inserts into this table are stamped now: one the pipeline reads, with Valkey up.
  public static isStamped(tableName: string): boolean {
    return SECURITY_DATA_ARRIVAL_TABLES.has(tableName) && Redis.isConnected();
  }

  private static scheduleFlush(): void {
    if (this.flushTimer) {
      return;
    }

    this.flushTimer = setTimeout((): void => {
      this.flushTimer = null;
      void this.flush().catch((): void => {
        // flush() logs its own failures.
      });
    }, SECURITY_DATA_ARRIVALS_FLUSH_DELAY_IN_MS);

    this.flushTimer.unref?.();
  }

  private static registerShutdownOnce(): void {
    if (this.isShutdownRegistered) {
      return;
    }

    this.isShutdownRegistered = true;
    GracefulShutdown.registerHandler(
      "security-data-arrivals",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        await this.flush();
      },
    );
  }
}
