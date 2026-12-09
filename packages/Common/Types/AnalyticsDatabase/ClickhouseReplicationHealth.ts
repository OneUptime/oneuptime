import AnalyticsTableName from "./AnalyticsTableName";

/*
 * CLICKHOUSE TABLES THAT TURN READ-ONLY, AND A KEEPER CLICKHOUSE CANNOT
 * REACH (#12765).
 *
 * Every OneUptime ClickHouse, a single server's included, keeps its
 * telemetry in Replicated tables that Keeper coordinates (Server/Utils/
 * AnalyticsDatabase/ClusterConfig). A table turns read-only when ClickHouse
 * loses its Keeper session - Keeper is down, or out of disk: on a single
 * server Keeper runs inside ClickHouse and keeps its log on ClickHouse's
 * disk - or when a replica loses its metadata in Keeper. ClickHouse then
 * refuses every insert into it, and still answers a ping, so OneUptime
 * Health said "Everything looks right." while no telemetry was saved.
 *
 * What the doctor (Types/InstallationHealth) now reads of it:
 *
 *   - system.replicas: how many of OneUptime's replicated tables are
 *     read-only, how many lost their Keeper session, how many replicas are
 *     missing;
 *   - system.distribution_queue: the inserts the Distributed tables hold
 *     for their shards, and whether sending them fails;
 *   - system.zookeeper_connection: whether ClickHouse holds a Keeper
 *     session;
 *   - the inserts ClickHouse refused for a reason no retry gets past, by
 *     table, as the telemetry writers met them (Server/Utils/Telemetry/
 *     TelemetryInsertRefusals). The writers give up on those at once, so
 *     the insert backpressure flag never saw them.
 *
 * Pure, with no Node or browser APIs.
 */

// OneUptime's replicated tables, on every replica ClickHouse answered for.
export interface ClickhouseReplicasState {
  tables: number;
  readOnlyTables: number;
  // Tables whose Keeper session expired: read-only until it is back.
  sessionExpiredTables: number;
  // How far the replica furthest behind its peers is, in seconds.
  maxDelaySeconds: number;
  // Replicas of the tables that Keeper knows of and that are not active.
  missingReplicas: number;
  // Some of the read-only tables, for the commands their fix names.
  readOnlyTableNames: Array<string>;
}

// The inserts OneUptime's Distributed tables hold for their shards.
export interface ClickhouseDistributionQueueState {
  files: number;
  // Of those, the files of a table whose last sends failed.
  failingFiles: number;
  // The most failed sends of one table's queue in a row.
  maxErrorCount: number;
  // That table; null when no send failed.
  failingTable: string | null;
}

// ClickHouse's Keeper sessions.
export interface ClickhouseKeeperState {
  sessions: number;
  expiredSessions: number;
  /*
   * The Keeper error ClickHouse answered the question with ("999"), when
   * it could not open a session to say; null when it said.
   */
  errorCode: string | null;
}

/*
 * The refusals no retry gets past, that say something is wrong with
 * ClickHouse rather than with the rows: the writer's code for each (the
 * ClickHouse client gives a code as a string).
 */
export enum ClickhouseInsertRefusalCode {
  NotEnoughSpace = "243",
  TableIsReadOnly = "242",
  KeeperException = "999",
  NoZookeeper = "225",
  AuthenticationFailed = "516",
}

// Each one's name in ClickHouse, as its log and its errors say it.
export const CLICKHOUSE_INSERT_REFUSAL_NAMES: Readonly<
  Record<ClickhouseInsertRefusalCode, string>
> = {
  [ClickhouseInsertRefusalCode.NotEnoughSpace]: "NOT_ENOUGH_SPACE",
  [ClickhouseInsertRefusalCode.TableIsReadOnly]: "TABLE_IS_READ_ONLY",
  [ClickhouseInsertRefusalCode.KeeperException]: "KEEPER_EXCEPTION",
  [ClickhouseInsertRefusalCode.NoZookeeper]: "NO_ZOOKEEPER",
  [ClickhouseInsertRefusalCode.AuthenticationFailed]: "AUTHENTICATION_FAILED",
};

// Keeper's own codes: a question ClickHouse answers with one cannot reach Keeper.
export const CLICKHOUSE_KEEPER_ERROR_CODES: ReadonlyArray<ClickhouseInsertRefusalCode> =
  [
    ClickhouseInsertRefusalCode.KeeperException,
    ClickhouseInsertRefusalCode.NoZookeeper,
  ];

// An insert ClickHouse last refused into a table, and when.
export interface ClickhouseInsertRefusal {
  // The table as the writer names it: LogItemV3.
  table: string;
  code: ClickhouseInsertRefusalCode;
  // ISO.
  at: string;
}

// The refusals of one kind: the tables, by their titles, and the latest.
export interface ClickhouseInsertRefusalGroup {
  code: ClickhouseInsertRefusalCode;
  name: string;
  tables: Array<string>;
  lastAt: string;
}

const REFUSAL_CODES: ReadonlyArray<string> = Object.values(
  ClickhouseInsertRefusalCode,
);

/*
 * A table's name - "LogItemV3", or "oneuptime.LogItemV3Local" with its
 * database - is at most this long, and of these characters: nothing a
 * terminal or a command would read otherwise.
 */
const MAX_TABLE_NAME_LENGTH: number = 200;
const TABLE_NAME: RegExp = /^[A-Za-z0-9_.-]+$/;

const LOCAL_TABLE_SUFFIX: string = "Local";

export function isClickhouseInsertRefusalCode(
  value: unknown,
): value is ClickhouseInsertRefusalCode {
  return typeof value === "string" && REFUSAL_CODES.includes(value);
}

/*
 * The refusal an insert's error is, or null for any other error. Duck-typed
 * on its code, as the writer reads ClickHouse's errors: a duplicated client
 * package makes errors that are not its ClickHouseError.
 */
export function getClickhouseInsertRefusalCode(
  err: unknown,
): ClickhouseInsertRefusalCode | null {
  if (!err || typeof err !== "object") {
    return null;
  }

  const code: unknown = (err as { code?: unknown }).code;
  const text: string =
    typeof code === "number" && Number.isInteger(code)
      ? String(code)
      : typeof code === "string"
        ? code.trim()
        : "";

  return isClickhouseInsertRefusalCode(text) ? text : null;
}

// A table's name as ClickHouse gives it, or null when it is not one.
export function readClickhouseTableName(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const name: string = value.trim();

  return name.length > 0 &&
    name.length <= MAX_TABLE_NAME_LENGTH &&
    TABLE_NAME.test(name)
    ? name
    : null;
}

/*
 * A table as a person reads it: OneUptime's telemetry tables by what they
 * hold - "Log" for LogItemV3 and its storage table LogItemV3Local,
 * "Exception Instance" for ExceptionItemV3 - and any other by its name.
 */
export function getClickhouseTableTitle(table: string): string {
  const base: string =
    table.endsWith(LOCAL_TABLE_SUFFIX) &&
    table.length > LOCAL_TABLE_SUFFIX.length
      ? table.slice(0, -LOCAL_TABLE_SUFFIX.length)
      : table;

  for (const [key, value] of Object.entries(AnalyticsTableName)) {
    if (value === base) {
      return key.replace(/([a-z])([A-Z])/g, "$1 $2");
    }
  }

  return table;
}

/*
 * Tables named in a finding: "oneuptime.LogItemV3Local,
 * oneuptime.SpanItemV3Local", and an ellipsis when there are more than are
 * named.
 */
export function formatClickhouseTableList(data: {
  names: Array<string>;
  count: number;
}): string {
  const list: string = data.names.join(", ");

  if (!list) {
    return "…";
  }

  return data.count > data.names.length ? `${list}, …` : list;
}

/*
 * One refusal as it was kept, or null when it is not one: a known code, a
 * table's name and a time.
 */
export function parseClickhouseInsertRefusal(data: {
  table: unknown;
  value: unknown;
}): ClickhouseInsertRefusal | null {
  const table: string | null = readClickhouseTableName(data.table);

  if (!table || !data.value || typeof data.value !== "object") {
    return null;
  }

  const value: { code?: unknown; at?: unknown } = data.value as {
    code?: unknown;
    at?: unknown;
  };

  if (!isClickhouseInsertRefusalCode(value.code)) {
    return null;
  }

  if (typeof value.at !== "string") {
    return null;
  }

  const at: Date = new Date(value.at);

  if (Number.isNaN(at.getTime())) {
    return null;
  }

  return { table: table, code: value.code, at: at.toISOString() };
}

/*
 * The refusals by kind, in the order of what to look at first - a full
 * disk turns tables read-only, and a Keeper out of reach does too - each
 * with its tables' titles, by name, and its latest time.
 */
export function groupClickhouseInsertRefusals(
  refusals: Array<ClickhouseInsertRefusal>,
): Array<ClickhouseInsertRefusalGroup> {
  const groups: Array<ClickhouseInsertRefusalGroup> = [];

  for (const code of Object.values(ClickhouseInsertRefusalCode)) {
    const ofCode: Array<ClickhouseInsertRefusal> = refusals.filter(
      (refusal: ClickhouseInsertRefusal): boolean => {
        return refusal.code === code;
      },
    );

    if (ofCode.length === 0) {
      continue;
    }

    const tables: Array<string> = Array.from(
      new Set(
        ofCode.map((refusal: ClickhouseInsertRefusal): string => {
          return getClickhouseTableTitle(refusal.table);
        }),
      ),
    ).sort((left: string, right: string): number => {
      return left.localeCompare(right);
    });

    const lastAt: string = ofCode.reduce(
      (latest: string, refusal: ClickhouseInsertRefusal): string => {
        return refusal.at > latest ? refusal.at : latest;
      },
      ofCode[0]!.at,
    );

    groups.push({
      code: code,
      name: CLICKHOUSE_INSERT_REFUSAL_NAMES[code],
      tables: tables,
      lastAt: lastAt,
    });
  }

  return groups;
}

/*
 * Whether ClickHouse holds no working Keeper session: it answered with a
 * Keeper error, a session it holds expired, or it holds none while it
 * keeps replicated tables. Null - it could not be read - is not out of
 * reach: the read-only tables say what it did to them.
 */
export function isClickhouseKeeperUnreachable(data: {
  keeper: ClickhouseKeeperState | null | undefined;
  replicas: ClickhouseReplicasState | null | undefined;
}): boolean {
  const keeper: ClickhouseKeeperState | null | undefined = data.keeper;

  if (!keeper) {
    return false;
  }

  if (keeper.errorCode || keeper.expiredSessions > 0) {
    return true;
  }

  return keeper.sessions === 0 && (data.replicas?.tables || 0) > 0;
}
