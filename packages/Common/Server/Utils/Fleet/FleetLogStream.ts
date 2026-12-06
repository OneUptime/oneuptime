import os from "os";
import Redis from "../../Infrastructure/Redis";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger, { RecentLogEntry } from "../Logger";
import { FLEET_ROLES, FleetRole } from "../../../Types/Fleet/FleetRole";
import {
  CheckInLogLine,
  CheckInLogLines,
  FLEET_LOG_KEPT_FOR_HOURS,
  FLEET_LOG_KEPT_FOR_MS,
  FLEET_LOG_MAX_MESSAGE_LENGTH,
  FLEET_LOG_MAX_REPLICA_LENGTH,
  FLEET_LOG_MAX_STACK_LENGTH,
  FleetLogAnswer,
  FleetLogLevel,
  FleetLogLevelFilter,
  FleetLogQuery,
  FleetLogRecord,
  FleetLogReplica,
  FleetLogSource,
  compareFleetLogRecords,
  isFleetLogKeptLevel,
  matchesFleetLogQuery,
  parseCheckInLogLines,
  parseFleetLogRecord,
  readFleetLogLevel,
  truncateFleetLogText,
} from "../../../Types/Fleet/FleetLog";

/*
 * EVERY ONEUPTIME PROCESS'S WARNINGS AND ERRORS, KEPT IN VALKEY FOR A DAY
 * (#12827). See Types/Fleet/FleetLog for what a line holds.
 *
 * Writing. Each process of the App image - the app, a worker, ingest, a
 * telemetry writer, the status pages - starts this once Valkey is
 * connected (App/Index.ts). The logger tells it of each line it keeps
 * (Logger.setRecentLogListener), already redacted as the process's own log
 * is; it keeps those of a warning or worse, and those below only while a
 * master admin has raised the process's log level (#12835), and every
 * FLEET_LOG_FLUSH_EVERY_MS sends them in one pipeline, never awaited by
 * the code that logged. Each role has a stream of its own, capped at
 * FLEET_LOG_STREAM_MAX_LENGTH lines and trimmed to the last day; the lines
 * below WARN go to a smaller stream of their own, so a debug flood never
 * pushes the errors out.
 *
 * Valkey runs with maxmemory-policy noeviction, so everything here is
 * bounded: the lines a process holds between two writes, each line's
 * message and stack, each stream's length and each key's life. A process
 * that logs more than it may hold between two writes, or that cannot reach
 * Valkey, keeps what it holds until it can and then writes a line saying
 * how many it could not keep: they are in its own log.
 *
 * Reading. Any app process reads every role's stream, newest first,
 * filtered as OneUptime Health > Diagnostic Logs asks (by level, role,
 * replica, time and an error reference or words), and the replicas that
 * wrote in the window. When Valkey cannot be read, the answer is this
 * process's own recent lines (the logger's ring buffer), and says so.
 *
 * The global probes and the global Runner have no Valkey: their check-ins
 * carry the lines they logged since the last one, and the app process that
 * takes the check-in keeps them here (keepCheckInLines).
 */

export const FLEET_LOG_STREAM_PREFIX: string = "fleet-logs";
export const FLEET_LOG_RAISED_STREAM_PREFIX: string = "fleet-logs-raised";
export const FLEET_LOG_REPLICAS_KEY: string = "fleet-logs-replicas";

// The most lines each role's stream keeps, and its raised lines' stream.
export const FLEET_LOG_STREAM_MAX_LENGTH: number = 2000;
export const FLEET_LOG_RAISED_STREAM_MAX_LENGTH: number = 1000;

// How often a process sends the lines it holds.
export const FLEET_LOG_FLUSH_EVERY_MS: number = 2000;

/*
 * The most lines a process holds between two writes: past them it counts
 * what it could not keep. A process that logs more warnings than this in
 * two seconds would otherwise push every other replica's out of its
 * role's stream.
 */
export const FLEET_LOG_MAX_PENDING_LINES: number = 100;
export const FLEET_LOG_MAX_PENDING_RAISED_LINES: number = 20;

// How long one write may take before its lines count as not kept.
export const FLEET_LOG_WRITE_TIMEOUT_MS: number = 5000;

// A key lives a little longer than the lines it keeps.
const KEY_TTL_SECONDS: number = (FLEET_LOG_KEPT_FOR_HOURS + 1) * 60 * 60;

const STREAM_FIELD: string = "line";

const READ_PAGE_SIZE: number = 500;

// A stream entry's id: `<ms>-<seq>`.
const STREAM_ID_PATTERN: RegExp = /^(\d{1,15})-(\d{1,15})$/;

// The most a read goes through of one stream: well past its cap.
const MAX_ENTRIES_READ_PER_STREAM: number = 2 * FLEET_LOG_STREAM_MAX_LENGTH;

export const fleetLogStreamKey: (
  role: FleetRole,
  isRaised: boolean,
) => string = (role: FleetRole, isRaised: boolean): string => {
  return `${isRaised ? FLEET_LOG_RAISED_STREAM_PREFIX : FLEET_LOG_STREAM_PREFIX}:${role}`;
};

// A replica's field in FLEET_LOG_REPLICAS_KEY: its role and its name.
const replicaField: (replica: FleetLogReplica) => string = (
  replica: FleetLogReplica,
): string => {
  return JSON.stringify([replica.role, replica.replica]);
};

const readReplicaField: (field: string) => FleetLogReplica | null = (
  field: string,
): FleetLogReplica | null => {
  try {
    const value: unknown = JSON.parse(field);

    if (
      Array.isArray(value) &&
      value.length === 2 &&
      FLEET_ROLES.includes(value[0] as FleetRole) &&
      typeof value[1] === "string" &&
      value[1]
    ) {
      return { role: value[0] as FleetRole, replica: value[1] };
    }
  } catch {
    // Not one this release wrote.
  }

  return null;
};

/*
 * The id just before `id` (`<ms>-<seq>`), for reading a stream backwards a
 * page at a time on any Valkey or Redis (an exclusive range needs 6.2).
 * Null before the first id there can be, or for one this cannot read. An
 * id Valkey generates counts its sequence within one millisecond, far
 * below where a number loses precision.
 */
export const previousStreamId: (id: string) => string | null = (
  id: string,
): string | null => {
  const match: RegExpMatchArray | null = STREAM_ID_PATTERN.exec(id);

  if (!match) {
    return null;
  }

  const ms: number = Number(match[1]);
  const seq: number = Number(match[2]);

  if (seq > 0) {
    return `${ms}-${seq - 1}`;
  }

  if (ms > 0) {
    return `${ms - 1}-18446744073709551615`;
  }

  return null;
};

// The slice of a Valkey pipeline the stream needs: injectable for tests.
export interface FleetLogPipeline {
  xadd(key: string, ...args: Array<string | number>): unknown;
  xtrim(key: string, ...args: Array<string | number>): unknown;
  expire(key: string, seconds: number): unknown;
  hset(key: string, field: string, value: string): unknown;
  exec(): Promise<Array<[Error | null, unknown]> | null>;
}

// The slice of the Valkey client the stream needs: injectable for tests.
export interface FleetLogClient {
  pipeline(): FleetLogPipeline;
  xrevrange(
    key: string,
    end: string,
    start: string,
    countToken: "COUNT",
    count: number,
  ): Promise<Array<[string, Array<string>]>>;
  hgetall(key: string): Promise<Record<string, string> | null>;
  hdel(key: string, ...fields: Array<string>): Promise<unknown>;
}

const withTimeout: <T>(
  promise: Promise<T>,
  ms: number,
  what: string,
) => Promise<T> = <T>(
  promise: Promise<T>,
  ms: number,
  what: string,
): Promise<T> => {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const timeout: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (reason: Error) => void) => {
      timer = setTimeout((): void => {
        // A no-break space: the figure keeps its unit on its line (#8303).
        reject(new Error(`${what} took longer than ${ms}\u00A0ms.`));
      }, ms);
      timer.unref?.();
    },
  );

  return Promise.race([promise, timeout]).finally((): void => {
    if (timer) {
      clearTimeout(timer);
    }
  });
};

const messageOf: (err: unknown) => string = (err: unknown): string => {
  return err instanceof Error ? err.message : String(err);
};

// A line as it is sent: the stream gives it its id.
type FleetLogLine = Omit<FleetLogRecord, "id">;

type FleetLogCommand = "xadd" | "xtrim" | "expire" | "hset";

/*
 * One pipeline's commands, and what each was, so a failure that does not
 * matter is told from one that does.
 */
class FleetLogBatch {
  private readonly commands: Array<FleetLogCommand> = [];

  public constructor(private readonly pipeline: FleetLogPipeline) {}

  public addLines(data: {
    key: string;
    maxLength: number;
    lines: Array<FleetLogLine>;
    keptFromMs: number;
  }): void {
    if (data.lines.length === 0) {
      return;
    }

    for (const line of data.lines) {
      this.pipeline.xadd(
        data.key,
        "MAXLEN",
        "~",
        data.maxLength,
        "*",
        STREAM_FIELD,
        JSON.stringify(line),
      );
      this.commands.push("xadd");
    }

    this.pipeline.xtrim(data.key, "MINID", "~", String(data.keptFromMs));
    this.commands.push("xtrim");
    this.pipeline.expire(data.key, KEY_TTL_SECONDS);
    this.commands.push("expire");
  }

  public addReplica(replica: FleetLogReplica, atMs: number): void {
    this.pipeline.hset(
      FLEET_LOG_REPLICAS_KEY,
      replicaField(replica),
      String(atMs),
    );
    this.commands.push("hset");
    this.pipeline.expire(FLEET_LOG_REPLICAS_KEY, KEY_TTL_SECONDS);
    this.commands.push("expire");
  }

  /*
   * Send them, within FLEET_LOG_WRITE_TIMEOUT_MS. Rejects with the first
   * command that failed - but for XTRIM's: a Valkey or Redis older than
   * 6.2 refuses MINID, and the cap, the key's life and reads that keep to
   * the last day still bound what is kept.
   */
  public async exec(what: string): Promise<void> {
    const results: Array<[Error | null, unknown]> | null = await withTimeout(
      this.pipeline.exec(),
      FLEET_LOG_WRITE_TIMEOUT_MS,
      what,
    );

    (results || []).forEach(
      (result: [Error | null, unknown], index: number): void => {
        if (result[0] && this.commands[index] !== "xtrim") {
          throw result[0];
        }
      },
    );
  }
}

// What a read found in one stream: at most the lines kept, and whether it held more.
interface FleetLogStreamRead {
  role: FleetRole;
  records: Array<FleetLogRecord>;
  more: boolean;
}

export interface FleetLogReadOptions {
  /*
   * Each role keeps its own newest `limitPerRole` lines, all of which the
   * answer holds (the support bundle, so every role is in it), in place of
   * the query's one limit across them.
   */
  limitPerRole?: number | undefined;
}

export class FleetLogStream {
  // This process's role and replica: none until start().
  private role: FleetRole | null = null;
  private replica: string = "";

  private pending: Array<FleetLogLine> = [];
  private pendingRaised: Array<FleetLogLine> = [];

  // Lines not kept since the last write, and since when.
  private notKept: number = 0;
  private notKeptSince: string | null = null;

  private flushing: Promise<void> | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  // Whether this process said its lines cannot reach Valkey, until they can.
  private saidUnavailable: boolean = false;

  public constructor(
    private readonly client: () => FleetLogClient | null = (): FleetLogClient | null => {
      return Redis.isConnected()
        ? (Redis.getClient() as unknown as FleetLogClient | null)
        : null;
    },
    private readonly now: () => number = Date.now,
  ) {}

  /*
   * Keep this process's warnings and errors in Valkey from now on, as
   * `role`, the replica `replica` (its hostname): once, after Valkey
   * connects. Its lines are sent on shutdown too, before Valkey closes.
   */
  public start(data: { role: FleetRole; replica?: string | undefined }): void {
    const isFirstStart: boolean = this.role === null;

    this.role = data.role;
    this.replica = truncateFleetLogText(
      (data.replica || os.hostname() || "unknown").trim() || "unknown",
      FLEET_LOG_MAX_REPLICA_LENGTH,
    );

    /*
     * What the process logged before Valkey connected - a setting it warned
     * of at boot - is still in the logger's ring buffer: held like any line.
     */
    if (isFirstStart) {
      for (const entry of logger.getRecentLogs()) {
        this.hear(entry);
      }
    }

    logger.setRecentLogListener((entry: RecentLogEntry): void => {
      this.hear(entry);
    });

    if (!this.timer) {
      this.timer = setInterval((): void => {
        void this.flush();
      }, FLEET_LOG_FLUSH_EVERY_MS);

      // Never what keeps the process up.
      this.timer.unref?.();
    }

    GracefulShutdown.registerHandler(
      "fleet-log-stream",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        await this.stop();
      },
    );
  }

  // Send what is held, and stop: the logger tells no one of its lines.
  public async stop(): Promise<void> {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }

    logger.setRecentLogListener(null);

    await this.flush();
  }

  // This process's role and replica, as its lines name them.
  public getReplica(): FleetLogReplica {
    return {
      role: this.role || FleetRole.App,
      replica: this.replica || os.hostname() || "unknown",
    };
  }

  /*
   * What the logger tells of each line it keeps. It runs inside the
   * logging call, so it only holds the line: never a round trip, never a
   * line of its own.
   */
  public hear(entry: RecentLogEntry): void {
    const role: FleetRole | null = this.role;
    const level: FleetLogLevel | null = readFleetLogLevel(entry.level);

    if (!role || !level) {
      return;
    }

    const isKept: boolean = isFleetLogKeptLevel(level);

    if (!isKept && !this.isLogLevelRaised()) {
      return;
    }

    const held: Array<FleetLogLine> = isKept
      ? this.pending
      : this.pendingRaised;
    const most: number = isKept
      ? FLEET_LOG_MAX_PENDING_LINES
      : FLEET_LOG_MAX_PENDING_RAISED_LINES;

    if (held.length >= most) {
      // A raised level's extra lines are best-effort: only warnings are counted.
      if (isKept) {
        this.countNotKept(1, entry.time);
      }

      return;
    }

    held.push({
      time: entry.time,
      level: level,
      role: role,
      replica: this.replica,
      reference: entry.reference || null,
      message: truncateFleetLogText(
        entry.message,
        FLEET_LOG_MAX_MESSAGE_LENGTH,
      ),
      stack: entry.stack
        ? truncateFleetLogText(entry.stack, FLEET_LOG_MAX_STACK_LENGTH)
        : null,
    });
  }

  /*
   * Send the lines held, in one pipeline. Never throws, and never runs
   * twice at once: a call while one runs waits for it.
   */
  public async flush(): Promise<void> {
    if (this.flushing) {
      return this.flushing;
    }

    this.flushing = this.write()
      .catch((): void => {
        // write() says what went wrong itself; a flush never rejects.
      })
      .finally((): void => {
        this.flushing = null;
      });

    return this.flushing;
  }

  /*
   * Keep what a global probe's or the global Runner's check-in sent under
   * CHECK_IN_LOG_LINES_FIELD, when it is something this reads: scheduled,
   * never awaited, so the check-in is answered as fast as before.
   */
  public keepSentLines(
    role: FleetRole.Probe | FleetRole.Runner,
    value: unknown,
  ): void {
    const sent: CheckInLogLines | null = parseCheckInLogLines(
      value,
      this.now(),
    );

    if (sent) {
      void this.keepCheckInLines(role, sent);
    }
  }

  /*
   * Keep the lines a global probe or the global Runner sent with its
   * check-in, under its role and hostname. Best-effort: never throws, and
   * drops them when Valkey cannot be reached - they are in its own log.
   */
  public async keepCheckInLines(
    role: FleetRole.Probe | FleetRole.Runner,
    sent: CheckInLogLines,
  ): Promise<void> {
    try {
      const client: FleetLogClient | null = this.connectedClient();

      if (!client || sent.lines.length === 0) {
        return;
      }

      const replica: string = truncateFleetLogText(
        sent.hostname,
        FLEET_LOG_MAX_REPLICA_LENGTH,
      );
      const nowMs: number = this.now();
      const batch: FleetLogBatch = new FleetLogBatch(client.pipeline());

      batch.addLines({
        key: fleetLogStreamKey(role, false),
        maxLength: FLEET_LOG_STREAM_MAX_LENGTH,
        keptFromMs: Math.max(0, nowMs - FLEET_LOG_KEPT_FOR_MS),
        lines: sent.lines.map((line: CheckInLogLine): FleetLogLine => {
          return {
            time: line.time,
            level: line.level,
            role: role,
            replica: replica,
            reference: line.reference,
            message: line.message,
            stack: line.stack,
          };
        }),
      });
      batch.addReplica({ role, replica }, nowMs);

      await batch.exec("Keeping a check-in's log lines in Valkey");
    } catch (err) {
      logger.debug(
        `Could not keep the ${role}'s log lines from its check-in in Valkey: ${messageOf(err)}`,
      );
    }
  }

  /*
   * The lines a reader asked for, newest first, from every process that
   * wrote in the window - or, when Valkey cannot be read, this process's
   * own, said to be. Never throws.
   */
  public async read(
    query: FleetLogQuery,
    options?: FleetLogReadOptions | undefined,
  ): Promise<FleetLogAnswer> {
    const client: FleetLogClient | null = this.connectedClient();

    if (!client) {
      return this.readThisProcess(
        query,
        "Valkey is not connected, so the lines of the other OneUptime processes cannot be read.",
      );
    }

    try {
      return await this.readFleet(client, query, options);
    } catch (err) {
      return this.readThisProcess(
        query,
        `Valkey could not be read (${messageOf(err)}), so the lines of the other OneUptime processes cannot be shown.`,
      );
    }
  }

  // The Valkey client, or null when it is not connected - or asking threw.
  private connectedClient(): FleetLogClient | null {
    try {
      return this.client();
    } catch {
      return null;
    }
  }

  // Whether a master admin raised this process's log level (#12835).
  private isLogLevelRaised(): boolean {
    try {
      return logger.getLogLevel() !== logger.getConfiguredLogLevel();
    } catch {
      return false;
    }
  }

  private countNotKept(count: number, since: string): void {
    this.notKept += count;

    if (!this.notKeptSince) {
      this.notKeptSince = since;
    }
  }

  private async write(): Promise<void> {
    const role: FleetRole | null = this.role;

    if (
      !role ||
      (this.pending.length === 0 &&
        this.pendingRaised.length === 0 &&
        this.notKept === 0)
    ) {
      return;
    }

    const client: FleetLogClient | null = this.connectedClient();

    if (!client) {
      // Held until Valkey is back, within FLEET_LOG_MAX_PENDING_LINES.
      this.sayUnavailable("Valkey is not connected");
      return;
    }

    const lines: Array<FleetLogLine> = this.pending;
    const raised: Array<FleetLogLine> = this.pendingRaised;
    const notKept: number = this.notKept;
    const notKeptSince: string | null = this.notKeptSince;

    this.pending = [];
    this.pendingRaised = [];
    this.notKept = 0;
    this.notKeptSince = null;

    if (notKept > 0) {
      lines.push(this.notKeptLine(role, notKept, notKeptSince));
    }

    try {
      const nowMs: number = this.now();
      const keptFromMs: number = Math.max(0, nowMs - FLEET_LOG_KEPT_FOR_MS);
      const batch: FleetLogBatch = new FleetLogBatch(client.pipeline());

      batch.addLines({
        key: fleetLogStreamKey(role, false),
        maxLength: FLEET_LOG_STREAM_MAX_LENGTH,
        keptFromMs: keptFromMs,
        lines: lines,
      });
      batch.addLines({
        key: fleetLogStreamKey(role, true),
        maxLength: FLEET_LOG_RAISED_STREAM_MAX_LENGTH,
        keptFromMs: keptFromMs,
        lines: raised,
      });
      batch.addReplica({ role, replica: this.replica }, nowMs);

      await batch.exec("Writing this process's warnings and errors to Valkey");

      this.saidUnavailable = false;
    } catch (err) {
      // Whether or not some of them were written, none is sent twice.
      this.countNotKept(
        lines.length - (notKept > 0 ? 1 : 0) + notKept,
        notKeptSince || lines[0]?.time || new Date(this.now()).toISOString(),
      );
      this.sayUnavailable(messageOf(err));
    }
  }

  // The line that says how many of this process's lines were not kept.
  private notKeptLine(
    role: FleetRole,
    count: number,
    since: string | null,
  ): FleetLogLine {
    return {
      time: new Date(this.now()).toISOString(),
      level: "WARN",
      role: role,
      replica: this.replica,
      reference: null,
      message: `Diagnostic Logs did not keep ${count} warning and error ${count === 1 ? "line" : "lines"} this process logged${since ? ` since ${since}` : ""}: it logged more than ${FLEET_LOG_MAX_PENDING_LINES} in ${FLEET_LOG_FLUSH_EVERY_MS / 1000} seconds, or Valkey could not be reached. They are in the process's own log (kubectl logs or docker compose logs).`,
      stack: null,
    };
  }

  /*
   * Say once, in this process's own log, that its lines cannot reach
   * Valkey, until they can again. The line itself is held like any other,
   * so Diagnostic Logs shows it once Valkey is back.
   */
  private sayUnavailable(reason: string): void {
    if (this.saidUnavailable) {
      return;
    }

    this.saidUnavailable = true;

    logger.warn(
      `OneUptime Health > Diagnostic Logs cannot keep this process's warnings and errors in Valkey (${reason}). This process keeps the next ${FLEET_LOG_MAX_PENDING_LINES} and sends them once Valkey can be reached; every line is still in its own log.`,
    );
  }

  private async readFleet(
    client: FleetLogClient,
    query: FleetLogQuery,
    options?: FleetLogReadOptions | undefined,
  ): Promise<FleetLogAnswer> {
    const nowMs: number = this.now();
    const sinceMs: number = Math.max(0, nowMs - query.windowInMinutes * 60000);
    const roles: ReadonlyArray<FleetRole> =
      query.roles.length > 0 ? query.roles : FLEET_ROLES;
    const readsRaised: boolean =
      query.levelFilter === FleetLogLevelFilter.Everything;
    const limitPerRole: number | undefined = options?.limitPerRole;
    const keep: number = limitPerRole || query.limit;

    const reads: Array<Promise<FleetLogStreamRead>> = [];

    for (const role of roles) {
      reads.push(this.readStream(client, role, false, query, sinceMs, keep));

      if (readsRaised) {
        reads.push(this.readStream(client, role, true, query, sinceMs, keep));
      }
    }

    const streams: Array<FleetLogStreamRead> = await Promise.all(reads);
    let records: Array<FleetLogRecord> = [];
    let isTruncated: boolean = streams.some(
      (stream: FleetLogStreamRead): boolean => {
        return stream.more;
      },
    );

    if (limitPerRole) {
      // A role's lines and its raised lines share its limit.
      for (const role of roles) {
        const ofRole: Array<FleetLogRecord> = streams
          .filter((stream: FleetLogStreamRead): boolean => {
            return stream.role === role;
          })
          .flatMap((stream: FleetLogStreamRead): Array<FleetLogRecord> => {
            return stream.records;
          })
          .sort(compareFleetLogRecords);

        isTruncated = isTruncated || ofRole.length > limitPerRole;
        records.push(...ofRole.slice(0, limitPerRole));
      }

      records.sort(compareFleetLogRecords);
    } else {
      for (const stream of streams) {
        records.push(...stream.records);
      }

      records.sort(compareFleetLogRecords);
      isTruncated = isTruncated || records.length > query.limit;
      records = records.slice(0, query.limit);
    }

    return {
      source: FleetLogSource.Fleet,
      records: records,
      isTruncated: isTruncated,
      replicas: await this.readReplicas(client, sinceMs, nowMs),
      answeredBy: this.getReplica(),
      unavailableReason: null,
      keptForHours: FLEET_LOG_KEPT_FOR_HOURS,
    };
  }

  /*
   * A stream's newest lines the query matches, from `sinceMs` on, at most
   * `keep` of them - and whether it held more.
   */
  private async readStream(
    client: FleetLogClient,
    role: FleetRole,
    isRaised: boolean,
    query: FleetLogQuery,
    sinceMs: number,
    keep: number,
  ): Promise<FleetLogStreamRead> {
    const key: string = fleetLogStreamKey(role, isRaised);
    const records: Array<FleetLogRecord> = [];
    let end: string | null = "+";
    let read: number = 0;

    while (end !== null && read < MAX_ENTRIES_READ_PER_STREAM) {
      const entries: Array<[string, Array<string>]> = await client.xrevrange(
        key,
        end,
        String(sinceMs),
        "COUNT",
        READ_PAGE_SIZE,
      );

      read += entries.length;

      for (const [id, fields] of entries) {
        const record: FleetLogRecord | null = this.readEntry(
          role,
          isRaised,
          id,
          fields,
        );

        if (!record || !matchesFleetLogQuery(record, query)) {
          continue;
        }

        if (records.length >= keep) {
          return { role, records, more: true };
        }

        records.push(record);
      }

      if (entries.length < READ_PAGE_SIZE) {
        break;
      }

      end = previousStreamId(entries[entries.length - 1]![0]);
    }

    return { role, records, more: false };
  }

  private readEntry(
    role: FleetRole,
    isRaised: boolean,
    id: string,
    fields: Array<string>,
  ): FleetLogRecord | null {
    try {
      const index: number = fields.indexOf(STREAM_FIELD);

      if (index < 0 || index % 2 !== 0) {
        return null;
      }

      const value: unknown = JSON.parse(fields[index + 1] || "");

      if (!value || typeof value !== "object" || Array.isArray(value)) {
        return null;
      }

      return parseFleetLogRecord({
        ...(value as Record<string, unknown>),
        // Where it is kept: unique across every stream.
        id: `${role}${isRaised ? "-raised" : ""}-${id}`,
        role: role,
      });
    } catch {
      return null;
    }
  }

  // The replicas that wrote a line since `sinceMs`; forgets those of more than a day ago.
  private async readReplicas(
    client: FleetLogClient,
    sinceMs: number,
    nowMs: number,
  ): Promise<Array<FleetLogReplica>> {
    const written: Record<string, string> =
      (await client.hgetall(FLEET_LOG_REPLICAS_KEY)) || {};
    const replicas: Array<FleetLogReplica> = [];
    const forgotten: Array<string> = [];

    for (const [field, value] of Object.entries(written)) {
      const replica: FleetLogReplica | null = readReplicaField(field);
      const lastMs: number = Number(value);

      if (
        !replica ||
        !Number.isFinite(lastMs) ||
        lastMs < nowMs - FLEET_LOG_KEPT_FOR_MS
      ) {
        forgotten.push(field);
        continue;
      }

      if (lastMs >= sinceMs) {
        replicas.push(replica);
      }
    }

    if (forgotten.length > 0) {
      client.hdel(FLEET_LOG_REPLICAS_KEY, ...forgotten).catch((): void => {
        // Forgotten next time.
      });
    }

    return replicas.sort(
      (left: FleetLogReplica, right: FleetLogReplica): number => {
        const byRole: number =
          FLEET_ROLES.indexOf(left.role) - FLEET_ROLES.indexOf(right.role);

        return byRole !== 0
          ? byRole
          : left.replica.localeCompare(right.replica);
      },
    );
  }

  /*
   * This process's own recent lines (the logger's ring buffer), filtered
   * as asked: what a reader gets when Valkey cannot be read.
   */
  private readThisProcess(
    query: FleetLogQuery,
    reason: string,
  ): FleetLogAnswer {
    const self: FleetLogReplica = this.getReplica();
    const sinceMs: number = this.now() - query.windowInMinutes * 60000;
    const entries: Array<RecentLogEntry> = logger.getRecentLogs();
    const records: Array<FleetLogRecord> = [];

    entries.forEach((entry: RecentLogEntry, index: number): void => {
      const record: FleetLogRecord | null = parseFleetLogRecord({
        id: `this-process-${String(index).padStart(6, "0")}`,
        time: entry.time,
        level: entry.level,
        role: self.role,
        replica: self.replica,
        reference: entry.reference || null,
        message: entry.message,
        stack: entry.stack || null,
      });

      if (
        record &&
        Date.parse(record.time) >= sinceMs &&
        matchesFleetLogQuery(record, query)
      ) {
        records.push(record);
      }
    });

    records.sort(compareFleetLogRecords);

    return {
      source: FleetLogSource.ThisProcess,
      records: records.slice(0, query.limit),
      isTruncated: records.length > query.limit,
      replicas: [self],
      answeredBy: self,
      unavailableReason: reason,
      keptForHours: FLEET_LOG_KEPT_FOR_HOURS,
    };
  }
}

const FleetLogStreamInstance: FleetLogStream = new FleetLogStream();

export default FleetLogStreamInstance;
