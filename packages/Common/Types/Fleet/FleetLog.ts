import { FLEET_ROLES, FleetRole, isFleetRole } from "./FleetRole";
import { isErrorReference } from "../Exception/UnexplainedError";

/*
 * THE WARNINGS AND ERRORS OF EVERY ONEUPTIME PROCESS, KEPT FOR A DAY (#12827).
 *
 * OneUptime Health > Diagnostic Logs and the support bundle showed the
 * recent lines of whichever app process answered: not the workers', where
 * notifications, monitor checks, crons and workflows run, nor ingest's, the
 * telemetry writers', the probes' or the Runner's; with two app replicas, a
 * reload showed another replica's; and a restart, the moment logs matter
 * most, emptied it.
 *
 * Now every process of the App image keeps its warning and error lines in
 * Valkey, a stream for each role (Server/Utils/Fleet/FleetLogStream), and
 * the global probes and the global Runner send theirs with their check-in
 * (CHECK_IN_LOG_LINES_FIELD), which the server keeps beside them. Each line
 * says when, at which level, which role and which replica (the pod or the
 * container) wrote it, the reference of the request it was written in, and
 * its message and stack, redacted as the process's own log redacts them.
 *
 * Lines below WARN are kept only while a master admin has raised a
 * service's log level (#12835), and then at most a few a second of each
 * process, in a stream of their own: a busy server's debug lines would
 * otherwise push its errors out.
 */

export type FleetLogLevel = "FATAL" | "ERROR" | "WARN" | "INFO" | "DEBUG";

export const FLEET_LOG_LEVELS: ReadonlyArray<FleetLogLevel> = [
  "FATAL",
  "ERROR",
  "WARN",
  "INFO",
  "DEBUG",
];

// The levels every process keeps: those of a warning or worse.
export const FLEET_LOG_KEPT_LEVELS: ReadonlyArray<FleetLogLevel> = [
  "FATAL",
  "ERROR",
  "WARN",
];

// How long a line is kept.
export const FLEET_LOG_KEPT_FOR_HOURS: number = 24;
export const FLEET_LOG_KEPT_FOR_MS: number =
  FLEET_LOG_KEPT_FOR_HOURS * 60 * 60 * 1000;

// The most a line keeps of its message, of its stack and of the replica's name.
export const FLEET_LOG_MAX_MESSAGE_LENGTH: number = 2000;
export const FLEET_LOG_MAX_STACK_LENGTH: number = 4000;
export const FLEET_LOG_MAX_REPLICA_LENGTH: number = 255;

const TRUNCATED_MARK: string = "… (truncated)";

export interface FleetLogRecord {
  /*
   * Where the line is kept: unique, and later for a line kept later. A
   * line read from one process's memory has one of its own.
   */
  id: string;
  // When it was written: ISO-8601, in UTC.
  time: string;
  level: FleetLogLevel;
  role: FleetRole;
  // The pod or the container that wrote it: its hostname.
  replica: string;
  // The reference of the request it was written in (#12829), or null.
  reference: string | null;
  message: string;
  // The stack of the Error it logged, or null.
  stack: string | null;
}

// A text cut to `max` characters, said to be cut.
export const truncateFleetLogText: (text: string, max: number) => string = (
  text: string,
  max: number,
): string => {
  if (text.length <= max) {
    return text;
  }

  return `${text.substring(0, max)}${TRUNCATED_MARK}`;
};

// A level as a line names it, or null: TRACE is DEBUG here.
export const readFleetLogLevel: (value: unknown) => FleetLogLevel | null = (
  value: unknown,
): FleetLogLevel | null => {
  if (typeof value !== "string") {
    return null;
  }

  const level: string = value.trim().toUpperCase();

  if (level === "TRACE") {
    return "DEBUG";
  }

  return FLEET_LOG_LEVELS.includes(level as FleetLogLevel)
    ? (level as FleetLogLevel)
    : null;
};

export const isFleetLogKeptLevel: (level: FleetLogLevel) => boolean = (
  level: FleetLogLevel,
): boolean => {
  return FLEET_LOG_KEPT_LEVELS.includes(level);
};

const readText: (value: unknown, max: number) => string | null = (
  value: unknown,
  max: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  return truncateFleetLogText(value, max);
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && typeof value !== "number") {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

/*
 * A line as kept or sent, bounded, or null when it is not one: anything an
 * older or newer process wrote that this does not read is left out, never
 * shown half-read.
 */
export const parseFleetLogRecord: (value: unknown) => FleetLogRecord | null = (
  value: unknown,
): FleetLogRecord | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const time: string | null = readTime(record["time"]);
  const level: FleetLogLevel | null = readFleetLogLevel(record["level"]);
  const replica: string | null = readText(
    record["replica"],
    FLEET_LOG_MAX_REPLICA_LENGTH,
  );
  const message: string | null = readText(
    record["message"],
    FLEET_LOG_MAX_MESSAGE_LENGTH,
  );

  if (
    typeof record["id"] !== "string" ||
    !record["id"] ||
    !time ||
    !level ||
    !isFleetRole(record["role"]) ||
    !replica ||
    message === null
  ) {
    return null;
  }

  return {
    id: record["id"],
    time: time,
    level: level,
    role: record["role"],
    replica: replica,
    reference: isErrorReference(record["reference"])
      ? record["reference"]
      : null,
    message: message,
    stack: readText(record["stack"], FLEET_LOG_MAX_STACK_LENGTH) || null,
  };
};

/*
 * ---------------------------------------------------------------------------
 * What the global probes and the global Runner send with their check-in
 *
 * They have no Valkey, so each sends the warning and error lines it logged
 * since its last check-in was answered, at most CHECK_IN_LOG_LINES_MAX of
 * them, with the name of its host. The server keeps those of a global
 * probe and of a global Runner beside the server's own (a project's own
 * probes and Runners are its project's, and are never kept). An older
 * probe or Runner sends none, and an older server reads none.
 * ---------------------------------------------------------------------------
 */
export const CHECK_IN_LOG_LINES_FIELD: string = "recentLogLines";
export const CHECK_IN_LOG_LINES_MAX: number = 50;

export interface CheckInLogLine {
  time: string;
  level: FleetLogLevel;
  reference: string | null;
  message: string;
  stack: string | null;
}

export interface CheckInLogLines {
  // The host the probe or the Runner runs on: its pod's or container's name.
  hostname: string;
  lines: Array<CheckInLogLine>;
}

/*
 * What a check-in sent, bounded: the lines of a warning or worse written
 * in the last day (and not later than a little after `nowMs`, for a clock
 * a little ahead), at most CHECK_IN_LOG_LINES_MAX of them, the latest
 * kept. Null when it sent none, or nothing this reads.
 */
export const parseCheckInLogLines: (
  value: unknown,
  nowMs: number,
) => CheckInLogLines | null = (
  value: unknown,
  nowMs: number,
): CheckInLogLines | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const sent: Record<string, unknown> = value as Record<string, unknown>;
  const hostname: string | null = readText(
    sent["hostname"],
    FLEET_LOG_MAX_REPLICA_LENGTH,
  );

  if (!hostname || !hostname.trim() || !Array.isArray(sent["lines"])) {
    return null;
  }

  const lines: Array<CheckInLogLine> = [];
  const allowedAheadMs: number = 5 * 60 * 1000;

  for (const item of (sent["lines"] as Array<unknown>).slice(
    -CHECK_IN_LOG_LINES_MAX,
  )) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const line: Record<string, unknown> = item as Record<string, unknown>;
    const time: string | null = readTime(line["time"]);
    const level: FleetLogLevel | null = readFleetLogLevel(line["level"]);
    const message: string | null = readText(
      line["message"],
      FLEET_LOG_MAX_MESSAGE_LENGTH,
    );

    if (!time || !level || !isFleetLogKeptLevel(level) || message === null) {
      continue;
    }

    const timeMs: number = Date.parse(time);

    if (
      timeMs < nowMs - FLEET_LOG_KEPT_FOR_MS ||
      timeMs > nowMs + allowedAheadMs
    ) {
      continue;
    }

    lines.push({
      time: time,
      level: level,
      reference: isErrorReference(line["reference"]) ? line["reference"] : null,
      message: message,
      stack: readText(line["stack"], FLEET_LOG_MAX_STACK_LENGTH) || null,
    });
  }

  return lines.length > 0 ? { hostname: hostname.trim(), lines: lines } : null;
};

/*
 * ---------------------------------------------------------------------------
 * What a reader asks for: OneUptime Health > Diagnostic Logs' filters
 * ---------------------------------------------------------------------------
 */

// Which levels a reader asks for.
export enum FleetLogLevelFilter {
  Errors = "errors",
  WarningsAndErrors = "warnings",
  // With the lines of a raised log level (#12835).
  Everything = "all",
}

export const FLEET_LOG_LEVEL_FILTERS: ReadonlyArray<FleetLogLevelFilter> = [
  FleetLogLevelFilter.WarningsAndErrors,
  FleetLogLevelFilter.Errors,
  FleetLogLevelFilter.Everything,
];

export const FLEET_LOG_LEVELS_OF_FILTER: Readonly<
  Record<FleetLogLevelFilter, ReadonlyArray<FleetLogLevel>>
> = {
  [FleetLogLevelFilter.Errors]: ["FATAL", "ERROR"],
  [FleetLogLevelFilter.WarningsAndErrors]: ["FATAL", "ERROR", "WARN"],
  [FleetLogLevelFilter.Everything]: FLEET_LOG_LEVELS,
};

// How far back a reader may look, in minutes: the last of them is everything kept.
export const FLEET_LOG_WINDOWS_IN_MINUTES: ReadonlyArray<number> = [
  15, 60, 360, 1440,
];

// The most lines one read answers with.
export const FLEET_LOG_MAX_LINES_SHOWN: number = 500;

/*
 * The most lines of each role the support bundle holds, newest first: each
 * role's are in it, however many another logged.
 */
export const SUPPORT_BUNDLE_LOG_LINES_PER_ROLE: number = 300;

export const FLEET_LOG_MAX_SEARCH_LENGTH: number = 200;

export interface FleetLogQuery {
  levelFilter: FleetLogLevelFilter;
  // Every role when empty.
  roles: Array<FleetRole>;
  // Every replica when null.
  replica: string | null;
  windowInMinutes: number;
  // An error reference, or words a line's message or stack holds: null for none.
  search: string | null;
  limit: number;
}

export const DEFAULT_FLEET_LOG_QUERY: FleetLogQuery = {
  levelFilter: FleetLogLevelFilter.WarningsAndErrors,
  roles: [],
  replica: null,
  windowInMinutes: 1440,
  search: null,
  limit: FLEET_LOG_MAX_LINES_SHOWN,
};

const firstOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (Array.isArray(value)) {
    return firstOf(value[0]);
  }

  return typeof value === "string" ? value : null;
};

/*
 * What a reader asked for, from a request's query (level, role, replica,
 * minutes, search, limit): what it does not say, or says in a way this
 * does not read, is the default - every role and replica, warnings and
 * errors, the whole day.
 */
export const readFleetLogQuery: (
  query: Record<string, unknown> | null | undefined,
) => FleetLogQuery = (
  query: Record<string, unknown> | null | undefined,
): FleetLogQuery => {
  const given: Record<string, unknown> = query || {};
  const level: string | null = firstOf(given["level"]);
  const roles: Array<FleetRole> = (firstOf(given["role"]) || "")
    .split(",")
    .map((role: string): string => {
      return role.trim().toLowerCase();
    })
    .filter((role: string): role is FleetRole => {
      return isFleetRole(role);
    });
  const replica: string = (firstOf(given["replica"]) || "").trim();
  const minutes: number = Number(firstOf(given["minutes"]));
  const search: string = (firstOf(given["search"]) || "").trim();
  const limit: number = Number(firstOf(given["limit"]));

  return {
    levelFilter: FLEET_LOG_LEVEL_FILTERS.includes(level as FleetLogLevelFilter)
      ? (level as FleetLogLevelFilter)
      : DEFAULT_FLEET_LOG_QUERY.levelFilter,
    roles: FLEET_ROLES.filter((role: FleetRole): boolean => {
      return roles.includes(role);
    }),
    replica: replica
      ? replica.substring(0, FLEET_LOG_MAX_REPLICA_LENGTH)
      : null,
    windowInMinutes: FLEET_LOG_WINDOWS_IN_MINUTES.includes(minutes)
      ? minutes
      : DEFAULT_FLEET_LOG_QUERY.windowInMinutes,
    search: search ? search.substring(0, FLEET_LOG_MAX_SEARCH_LENGTH) : null,
    limit:
      Number.isInteger(limit) && limit > 0
        ? Math.min(limit, FLEET_LOG_MAX_LINES_SHOWN)
        : DEFAULT_FLEET_LOG_QUERY.limit,
  };
};

/*
 * Whether a line is one the reader asked for, but for its role and time,
 * which the read itself picks. A search that is an error reference finds
 * the lines of that request; other words, the lines whose message, stack
 * or replica hold them, in any case.
 */
export const matchesFleetLogQuery: (
  record: FleetLogRecord,
  query: FleetLogQuery,
) => boolean = (record: FleetLogRecord, query: FleetLogQuery): boolean => {
  if (!FLEET_LOG_LEVELS_OF_FILTER[query.levelFilter].includes(record.level)) {
    return false;
  }

  if (query.roles.length > 0 && !query.roles.includes(record.role)) {
    return false;
  }

  if (query.replica && record.replica !== query.replica) {
    return false;
  }

  if (!query.search) {
    return true;
  }

  const search: string = query.search.toLowerCase();

  if (isErrorReference(search) && record.reference === search) {
    return true;
  }

  return (
    record.message.toLowerCase().includes(search) ||
    (record.stack || "").toLowerCase().includes(search) ||
    record.replica.toLowerCase().includes(search)
  );
};

// Newest first; for one time, the line kept later first.
export const compareFleetLogRecords: (
  left: FleetLogRecord,
  right: FleetLogRecord,
) => number = (left: FleetLogRecord, right: FleetLogRecord): number => {
  const byTime: number = Date.parse(right.time) - Date.parse(left.time);

  if (byTime !== 0) {
    return byTime;
  }

  return right.id < left.id ? -1 : right.id > left.id ? 1 : 0;
};

/*
 * ---------------------------------------------------------------------------
 * What a read answers
 * ---------------------------------------------------------------------------
 */

export enum FleetLogSource {
  // Every process's lines, from Valkey.
  Fleet = "fleet",
  // Valkey could not be read, or the server runs without it: the lines of the process that answered.
  ThisProcess = "this-process",
}

export interface FleetLogReplica {
  role: FleetRole;
  replica: string;
}

export interface FleetLogAnswer {
  source: FleetLogSource;
  records: Array<FleetLogRecord>;
  // More lines matched than the answer holds.
  isTruncated: boolean;
  // The replicas that wrote a line in the window, for the replica filter.
  replicas: Array<FleetLogReplica>;
  // The process that answered.
  answeredBy: FleetLogReplica;
  // Why Valkey could not be read, when it could not.
  unavailableReason: string | null;
  keptForHours: number;
}
