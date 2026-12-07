import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { readLogRetentionInDays } from "../../../Types/Retention/LogRetention";
import {
  CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
  FULL_CHECK_RETENTION,
  KEEP_EVERY_CHECK_IN_FULL,
} from "../../../Types/Retention/StoredCheckRetention";
import {
  EVIDENCE_TRIMMED_FOR_AGE_FIELD,
  EVIDENCE_TRUNCATED_FIELD,
} from "../../../Utils/Monitor/StoredCheckEvidence";
import { IsBillingEnabled } from "../../EnvironmentConfig";
import GlobalCache from "../../Infrastructure/GlobalCache";
import DataMigrationService from "../../Services/DataMigrationService";
import GlobalConfigService from "../../Services/GlobalConfigService";
import EventLoop from "../EventLoop";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import {
  STORED_LOG_COLUMNS,
  STORED_LOG_TABLES,
  StoredLogScreenshotsStatement,
  StoredLogTable,
  isOverDatabaseLimits,
  runInOwnTransaction,
} from "./StoredLogScreenshots";

/*
 * TRIMMING THE CHECKS INCIDENTS, ALERTS AND STATUS CHANGES KEEP, ONCE THEY
 * ARE OLD (OneUptime issue #12203).
 *
 * An incident or an alert a monitor opens keeps the check that opened it,
 * each change of its state keeps the check behind it, and so does each
 * change of a monitor's status:
 *
 *   - IncidentStateTimeline.stateChangeLog, AlertStateTimeline.stateChangeLog,
 *   - Alert.createdStateLog, Incident.createdStateLog,
 *   - MonitorStatusTimeline.statusChangeLog.
 *
 * Each is up to 256 KB of JSON (StoredCheckEvidence), most of it a Website
 * or API monitor's response body, and the rows are kept for years. A check
 * is kept in full for Types/Retention/StoredCheckRetention's length - 90
 * days on OneUptime Cloud, the master admin's pick on a self-hosted server
 * - and then keeps its summary only. This trims the checks past that
 * length, for the Workers job Monitor:TrimAgedStoredChecks.
 *
 * WHAT A TRIMMED CHECK KEEPS
 *
 *   - Its evaluation summary, when it fits: the criteria the check matched
 *     and what each filter found, which View Cause words a change's root
 *     cause from (StatusChangeCauseWording).
 *   - Its other top-level fields, the smallest first, while the whole fits
 *     KEPT_FIELDS_MAX_BYTES: the status code, the response time, when and
 *     where the check ran, whether it was online, the headers, a failure.
 *     The response body and anything else that large go.
 *   - isEvidenceTruncated: true, so View Logs says the check was trimmed
 *     (TrimmedLogNote), and TRIMMED_FOR_AGE_FIELD: why, after how many
 *     days, and the fields that went.
 *
 * So no trimmed check passes TRIMMED_MAX_JSON_BYTES. An incident's or an
 * alert's Evaluation details and Monitor Summary are columns of their own,
 * and stay whole.
 *
 * Only that column of that row is written: not "updatedAt", not "version" -
 * trimming storage is no change anyone made - and no hook, workflow or
 * notification runs. Deleted rows are trimmed too: they take the space all
 * the same.
 *
 * HOW
 *
 * Each table is walked by its age column (AGED_CHECK_TIME_COLUMNS), oldest
 * first, through the index on it, from where the last run stopped to the
 * cutoff (now less the length), a page of SCAN_PAGE_SIZE rows at a time:
 * one read finds where the page ends, a second the page's rows whose check
 * is stored at CANDIDATE_MIN_STORED_BYTES or more. That size is
 * pg_column_size, which reads it from the TOAST pointer; a check stored
 * under it - most API checks, every check with no body - is left as it is,
 * and costs the walk nothing to pass.
 *
 * Each candidate is trimmed by one UPDATE of its own (buildTrimStatement),
 * in Postgres: the check is never read into Node. Each runs in a
 * transaction of its own with STATEMENT_TIMEOUT_MS and LOCK_TIMEOUT_MS set
 * on it, holds one row's lock for as long as it takes, and commits. Its
 * WHERE checks the size again and skips a check already trimmed (one that
 * holds TRIMMED_FOR_AGE_FIELD), so a row is never written twice. A check
 * Postgres cannot trim within its limits - one of the oversized checks
 * stored before #9189, which OversizedStoredChecks has not reached yet - is
 * replaced by the markers alone (buildMarkersOnlyStatement). A row that
 * fails otherwise - a lock it waited too long for, a lost connection - is
 * logged, and the table's walk stops there for the run: the next run starts
 * at that row.
 *
 * Where each table's walk got to - the age and id of the last row it is
 * done with - is kept in the cache (GlobalCache) between runs. A walk that
 * reaches the cutoff keeps the cutoff, so the next run reads only the rows
 * that have aged past the length since. Rows are written with their age
 * column set to the moment they are written, so no row turns up behind the
 * walk later. If the cache loses it, the walk starts over from the oldest
 * row: that costs time, not writes, as every trimmed check is skipped.
 *
 * A length made longer leaves the checks trimmed already as they are, and
 * the walk waits where it is until checks age past the new length; one
 * made shorter trims what is newly past it at the next run. Forever (or a
 * length that cannot be read) trims nothing.
 *
 * HOW MUCH, HOW OFTEN
 *
 * Hourly, so each run after the first ones reads an hour's rows. A run
 * stops starting work once TRIM_TIME_BUDGET_MS is spent, or at the job's
 * deadline: the checks a server has kept for years before it upgraded are
 * trimmed over its first days, a bounded amount of work an hour. Postgres
 * reuses the space a trimmed check leaves, so the tables stop growing with
 * old bodies, but it does not give it back to the disk: an installation
 * that wants the disk back runs VACUUM FULL or pg_repack on the tables
 * afterwards.
 */

export type AgedStoredChecksQueryRunner = (
  sql: string,
  params: Array<unknown>,
) => Promise<Array<Record<string, unknown>>>;

/*
 * Runs one statement in a transaction of its own, with a statement timeout
 * and a lock timeout set on that transaction alone.
 */
export type AgedStoredChecksStatementRunner = (data: {
  sql: string;
  params: Array<unknown>;
  statementTimeoutMs: number;
  lockTimeoutMs: number;
}) => Promise<Array<Record<string, unknown>>>;

// The order a run walks the tables in: the biggest first.
export const AGED_CHECK_TABLES: ReadonlyArray<StoredLogTable> =
  STORED_LOG_TABLES;

/*
 * The column each table is walked by, an index on each: when the state or
 * the status began, when the incident was declared, when the alert was
 * created. Fixed here, never taken from a caller.
 */
export const AGED_CHECK_TIME_COLUMNS: Record<StoredLogTable, string> = {
  [StoredLogTable.IncidentStateTimeline]: "startsAt",
  [StoredLogTable.AlertStateTimeline]: "startsAt",
  [StoredLogTable.Alert]: "createdAt",
  [StoredLogTable.Incident]: "declaredAt",
  [StoredLogTable.MonitorStatusTimeline]: "startsAt",
};

// The field a check's evaluation summary is kept in, kept first.
export const EVALUATION_SUMMARY_FIELD: string = "evaluationSummary";

// Says why a check was trimmed, beside isEvidenceTruncated.
export const TRIMMED_FOR_AGE_FIELD: string = EVIDENCE_TRIMMED_FOR_AGE_FIELD;

export const TRIMMED_FOR_AGE_NOTE: string =
  "This check was kept in full for keptInFullForDays days and then trimmed to its summary: its evaluation summary and its smaller fields. removedFields lists the fields that went.";

// The stored size from which a check is trimmed: see HOW above.
export const CANDIDATE_MIN_STORED_BYTES: number = 8 * 1024;

// The most a trimmed check's JSON may take, markers included.
export const TRIMMED_MAX_JSON_BYTES: number = 16 * 1024;

// What the markers may take, at most: a note and a list of field names.
export const MARKERS_MAX_BYTES: number = 1024;

// The most the fields a trimmed check keeps may take, as JSON.
export const KEPT_FIELDS_MAX_BYTES: number =
  TRIMMED_MAX_JSON_BYTES - MARKERS_MAX_BYTES;

// Rows one page of a walk covers, at most.
export const SCAN_PAGE_SIZE: number = 1000;

/*
 * How long one trim may run before Postgres cancels it: a check is 256 KB
 * of JSON at most, trimmed in milliseconds. Set on the trim's transaction
 * alone.
 */
export const STATEMENT_TIMEOUT_MS: number = 30 * 1000;

/*
 * How long one trim waits for its row's lock - a row being written just
 * then - before it gives up and the next run tries again.
 */
export const LOCK_TIMEOUT_MS: number = 3 * 1000;

// How long a run may keep starting work.
export const TRIM_TIME_BUDGET_MS: number = 10 * 60 * 1000;

export const CURSOR_CACHE_NAMESPACE: string = "trim-aged-stored-checks";

/*
 * How long the cache keeps where a walk got to. Every run that reads a
 * table keeps it again, so it lapses only on a server that keeps every
 * check in full for this long.
 */
export const CURSOR_EXPIRES_IN_DAYS: number = 30;

// The id below every other: a cursor at the cutoff, before any row of it.
export const ZERO_UUID: string = "00000000-0000-0000-0000-000000000000";

export interface AgedStoredChecksLimits {
  scanPageSize: number;
  statementTimeoutMs: number;
  lockTimeoutMs: number;
}

export const DEFAULT_LIMITS: AgedStoredChecksLimits = {
  scanPageSize: SCAN_PAGE_SIZE,
  statementTimeoutMs: STATEMENT_TIMEOUT_MS,
  lockTimeoutMs: LOCK_TIMEOUT_MS,
};

/*
 * Where a table's walk got to: the age and id of the last row it is done
 * with. The age is an ISO 8601 time to the microsecond, as Postgres keeps
 * it - a JavaScript Date would round it to the millisecond, and a walk that
 * lost the microseconds of its last row would read that row again.
 */
export interface AgedCheckCursor {
  at: string;
  id: string;
}

export interface AgedCheckCandidate {
  id: string;
  at: string;
  storedBytes: number;
}

export enum TrimOutcome {
  Trimmed = "Trimmed",
  ReplacedByMarkers = "ReplacedByMarkers",
  // Nothing to write: trimmed already, or no longer as big.
  Skipped = "Skipped",
  Failed = "Failed",
}

export interface AgedChecksTableResult {
  table: StoredLogTable;
  rowsTrimmed: number;
  rowsReplacedByMarkers: number;
  // What the rows trimmed or replaced took as stored, before.
  storedBytesBefore: number;
  // And after.
  storedBytesAfter: number;
  failedRows: number;
  // The walk reached the cutoff: every check past the length is trimmed.
  isCaughtUp: boolean;
  // The time budget ran out before the walk reached the cutoff.
  isCutShort: boolean;
}

export interface AgedStoredChecksSummary {
  // How long checks are kept in full: KEEP_EVERY_CHECK_IN_FULL for Forever.
  keptInFullForDays: number;
  rowsTrimmed: number;
  rowsReplacedByMarkers: number;
  storedBytesBefore: number;
  storedBytesAfter: number;
  failedRows: number;
  // Tables whose walk failed this run: logged, and tried again next run.
  failedTables: number;
  // The time budget ran out before every table caught up.
  isCutShort: boolean;
  // The length could not be read: nothing was trimmed this run.
  isLengthUnread: boolean;
}

// Collects a statement's parameters, numbering them as Postgres does.
class StatementParams {
  public readonly values: Array<unknown> = [];

  public add(value: unknown): string {
    this.values.push(value);
    return `$${this.values.length}`;
  }
}

function toPositiveCount(value: number): number {
  return Math.max(1, Math.floor(value));
}

// An id as Postgres gave it, or undefined when it is none.
function readId(value: unknown): string | undefined {
  const id: string = typeof value === "string" ? value : "";

  return ObjectID.isValidUUID(id) || id === ZERO_UUID ? id : undefined;
}

// An ISO 8601 time, to the microsecond: what a cursor's age may be.
const CURSOR_TIME_PATTERN: RegExp =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,6})?Z$/;

// A time as Postgres gave it, or undefined when it is none.
function readTime(value: unknown): string | undefined {
  return typeof value === "string" && CURSOR_TIME_PATTERN.test(value)
    ? value
    : undefined;
}

// A cursor as the cache kept it, or undefined when it is none.
export function readCursorText(text: unknown): AgedCheckCursor | undefined {
  if (typeof text !== "string" || !text) {
    return undefined;
  }

  try {
    const value: unknown = JSON.parse(text);
    const at: string | undefined = readTime(
      (value as { at?: unknown } | null)?.at,
    );
    const id: string | undefined = readId(
      (value as { id?: unknown } | null)?.id,
    );

    return at && id ? { at, id } : undefined;
  } catch {
    return undefined;
  }
}

// A row's age as a cursor keeps it: UTC, to the microsecond.
function timeText(column: string): string {
  return `to_char(t."${column}" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')`;
}

/*
 * The rows a page may take: older than the cutoff, and after the cursor.
 * The plain bound on the age column lets Postgres start the index scan at
 * the cursor; the row comparison then steps past the rows of the same age
 * the walk is done with.
 */
function walkConditions(data: {
  params: StatementParams;
  timeColumn: string;
  before: Date;
  after?: AgedCheckCursor | undefined;
}): Array<string> {
  const conditions: Array<string> = [
    `t."${data.timeColumn}" < ${data.params.add(data.before.toISOString())}::timestamptz`,
  ];

  if (data.after) {
    const at: string = data.params.add(data.after.at);
    const id: string = data.params.add(data.after.id);

    conditions.push(`t."${data.timeColumn}" >= ${at}::timestamptz`);
    conditions.push(
      `(t."${data.timeColumn}", t."_id") > (${at}::timestamptz, ${id}::uuid)`,
    );
  }

  return conditions;
}

/*
 * The last row of the page that starts after the cursor: SCAN_PAGE_SIZE
 * rows on, in the walk's order. No row when fewer are left before the
 * cutoff: the page then runs to the cutoff.
 */
export function buildPageEndStatement(data: {
  table: StoredLogTable;
  before: Date;
  after?: AgedCheckCursor | undefined;
  pageSize?: number | undefined;
}): StoredLogScreenshotsStatement {
  const timeColumn: string = AGED_CHECK_TIME_COLUMNS[data.table];
  const params: StatementParams = new StatementParams();
  const conditions: Array<string> = walkConditions({
    params,
    timeColumn,
    before: data.before,
    after: data.after,
  });
  const offset: string = params.add(
    toPositiveCount(data.pageSize ?? SCAN_PAGE_SIZE) - 1,
  );

  return {
    sql: `SELECT ${timeText(timeColumn)} AS "at", t."_id"::text AS "id"
FROM "${data.table}" t
WHERE ${conditions.join("\n  AND ")}
ORDER BY t."${timeColumn}" ASC, t."_id" ASC
OFFSET ${offset} LIMIT 1`,
    params: params.values,
  };
}

/*
 * The page's rows whose check is stored at minStoredBytes or more: after
 * the cursor, through the page's last row (or to the cutoff), in the walk's
 * order. Reads no check: pg_column_size reads the TOAST pointer.
 */
export function buildPageCandidatesStatement(data: {
  table: StoredLogTable;
  before: Date;
  after?: AgedCheckCursor | undefined;
  through?: AgedCheckCursor | undefined;
  minStoredBytes?: number | undefined;
}): StoredLogScreenshotsStatement {
  const timeColumn: string = AGED_CHECK_TIME_COLUMNS[data.table];
  const column: string = STORED_LOG_COLUMNS[data.table];
  const params: StatementParams = new StatementParams();
  const conditions: Array<string> = walkConditions({
    params,
    timeColumn,
    before: data.before,
    after: data.after,
  });

  if (data.through) {
    const at: string = params.add(data.through.at);
    const id: string = params.add(data.through.id);

    conditions.push(`t."${timeColumn}" <= ${at}::timestamptz`);
    conditions.push(
      `(t."${timeColumn}", t."_id") <= (${at}::timestamptz, ${id}::uuid)`,
    );
  }

  conditions.push(
    `pg_column_size(t."${column}") >= ${params.add(
      toPositiveCount(data.minStoredBytes ?? CANDIDATE_MIN_STORED_BYTES),
    )}`,
  );

  return {
    sql: `SELECT t."_id"::text AS "id", ${timeText(timeColumn)} AS "at",
  pg_column_size(t."${column}") AS "storedBytes"
FROM "${data.table}" t
WHERE ${conditions.join("\n  AND ")}
ORDER BY t."${timeColumn}" ASC, t."_id" ASC`,
    params: params.values,
  };
}

/*
 * The markers a trimmed check carries, as a jsonb expression:
 * isEvidenceTruncated, and why, after how many days, and what went.
 */
function markersExpression(data: {
  noteParam: string;
  daysParam: string;
  removedFieldsExpression: string;
}): string {
  return `jsonb_build_object('${EVIDENCE_TRUNCATED_FIELD}', true, '${TRIMMED_FOR_AGE_FIELD}', jsonb_build_object('note', ${data.noteParam}::text, 'keptInFullForDays', ${data.daysParam}::integer, 'removedFields', ${data.removedFieldsExpression}))`;
}

/*
 * One row's check, trimmed to its summary in SQL (see WHAT A TRIMMED CHECK
 * KEEPS above), by the row's id, while it is still stored at minStoredBytes
 * or more and was not trimmed for its age before. Returns the row's id and
 * the size its check is stored at now, or no row when there was nothing to
 * trim. The check is read only by Postgres.
 *
 * Each field is counted at the length it takes in the JSON: its name, its
 * value and the punctuation between them. The fields other than the
 * evaluation summary are taken the smallest first, ties by name, so the
 * ones kept are the same however often a check is trimmed.
 */
export function buildTrimStatement(data: {
  table: StoredLogTable;
  id: string;
  keptInFullForDays: number;
  minStoredBytes?: number | undefined;
  keptFieldsMaxBytes?: number | undefined;
}): StoredLogScreenshotsStatement {
  const column: string = STORED_LOG_COLUMNS[data.table];
  const params: StatementParams = new StatementParams();

  const idParam: string = params.add(data.id);
  const minStoredParam: string = params.add(
    toPositiveCount(data.minStoredBytes ?? CANDIDATE_MIN_STORED_BYTES),
  );
  const keptMaxParam: string = params.add(
    toPositiveCount(data.keptFieldsMaxBytes ?? KEPT_FIELDS_MAX_BYTES),
  );
  const noteParam: string = params.add(TRIMMED_FOR_AGE_NOTE);
  const daysParam: string = params.add(toPositiveCount(data.keptInFullForDays));

  const sql: string = `WITH "target" AS (
  SELECT t."_id" AS "id", t."${column}" AS "log"
  FROM "${data.table}" t
  WHERE t."_id" = ${idParam}::uuid
    AND pg_column_size(t."${column}") >= ${minStoredParam}
    AND jsonb_typeof(t."${column}") = 'object'
    AND NOT (t."${column}" ? '${TRIMMED_FOR_AGE_FIELD}')
),
"fields" AS (
  SELECT e."key", e."value",
    octet_length(e."key") + octet_length(e."value"::text) + 6 AS "bytes"
  FROM "target" g
  CROSS JOIN LATERAL jsonb_each(g."log") e
),
"summary" AS (
  SELECT COALESCE(max(f."bytes") FILTER (WHERE f."key" = '${EVALUATION_SUMMARY_FIELD}' AND f."bytes" <= ${keptMaxParam}), 0) AS "bytes"
  FROM "fields" f
),
"others" AS (
  SELECT f."key", f."value",
    sum(f."bytes") OVER (ORDER BY f."bytes", f."key" ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS "running"
  FROM "fields" f
  WHERE f."key" <> '${EVALUATION_SUMMARY_FIELD}'
),
"kept" AS (
  SELECT f."key", f."value"
  FROM "fields" f, "summary" s
  WHERE f."key" = '${EVALUATION_SUMMARY_FIELD}' AND s."bytes" > 0
  UNION ALL
  SELECT o."key", o."value"
  FROM "others" o, "summary" s
  WHERE o."running" + s."bytes" <= ${keptMaxParam}
),
"result" AS (
  SELECT g."id",
    COALESCE((SELECT jsonb_object_agg(k."key", k."value") FROM "kept" k), '{}'::jsonb)
      || ${markersExpression({
        noteParam,
        daysParam,
        removedFieldsExpression: `COALESCE((SELECT jsonb_agg(f."key" ORDER BY f."key") FROM "fields" f WHERE NOT EXISTS (SELECT 1 FROM "kept" k WHERE k."key" = f."key")), '[]'::jsonb)`,
      })} AS "log"
  FROM "target" g
)
UPDATE "${data.table}" t
SET "${column}" = r."log"
FROM "result" r
WHERE t."_id" = r."id"
  AND pg_column_size(t."${column}") >= ${minStoredParam}
RETURNING t."_id"::text AS "id", pg_column_size(t."${column}") AS "storedBytes"`;

  return { sql, params: params.values };
}

/*
 * One row's check replaced by the markers alone, by the row's id, while it
 * is still stored at minStoredBytes or more: for a check too big to trim in
 * SQL. Reads none of it - pg_column_size reads the TOAST pointer.
 */
export function buildMarkersOnlyStatement(data: {
  table: StoredLogTable;
  id: string;
  keptInFullForDays: number;
  minStoredBytes?: number | undefined;
}): StoredLogScreenshotsStatement {
  const column: string = STORED_LOG_COLUMNS[data.table];
  const params: StatementParams = new StatementParams();

  const idParam: string = params.add(data.id);
  const minStoredParam: string = params.add(
    toPositiveCount(data.minStoredBytes ?? CANDIDATE_MIN_STORED_BYTES),
  );
  const noteParam: string = params.add(TRIMMED_FOR_AGE_NOTE);
  const daysParam: string = params.add(toPositiveCount(data.keptInFullForDays));

  return {
    sql: `UPDATE "${data.table}" t
SET "${column}" = ${markersExpression({ noteParam, daysParam, removedFieldsExpression: `'"all"'::jsonb` })}
WHERE t."_id" = ${idParam}::uuid
  AND pg_column_size(t."${column}") >= ${minStoredParam}
RETURNING t."_id"::text AS "id", pg_column_size(t."${column}") AS "storedBytes"`,
    params: params.values,
  };
}

// Was this error Postgres saying the check is too big to trim in SQL?
export function isTooBigToTrim(error: unknown): boolean {
  return isOverDatabaseLimits(error);
}

/*
 * The cutoff for a length: checks older than this are trimmed. A length of
 * time, N x 24 hours, in every zone the server runs in: stepped on the
 * server's own calendar it was an hour short or long across a clock change.
 */
export function getCutoff(now: Date, keptInFullForDays: number): Date {
  return OneUptimeDate.addRemoveDurationInDays(now, -keptInFullForDays);
}

function readCandidates(
  rows: Array<Record<string, unknown>>,
): Array<AgedCheckCandidate> {
  const candidates: Array<AgedCheckCandidate> = [];

  for (const row of rows) {
    const id: string | undefined = readId(row["id"]);
    const at: string | undefined = readTime(row["at"]);

    if (!id || !at) {
      continue;
    }

    const storedBytes: number = Number(row["storedBytes"]);

    candidates.push({
      id: id,
      at: at,
      storedBytes: Number.isFinite(storedBytes) ? storedBytes : 0,
    });
  }

  return candidates;
}

const FRACTION_OF_A_SECOND: RegExp = /\.(\d{1,6})Z$/;

/*
 * A time's fraction of a second, as six digits: ".5Z", ".500Z" and
 * ".500000Z" are all "500000", and no fraction is "000000".
 */
function microsecondsOf(at: string): string {
  const fraction: string = FRACTION_OF_A_SECOND.exec(at)?.[1] || "";

  return fraction.padEnd(6, "0");
}

// Is cursor a past cursor b, in the walk's order? Ages compare as Postgres does.
export function isCursorAfter(
  a: AgedCheckCursor,
  b: AgedCheckCursor | undefined,
): boolean {
  if (!b) {
    return true;
  }

  const aTime: number = Date.parse(a.at);
  const bTime: number = Date.parse(b.at);

  if (aTime !== bTime) {
    return aTime > bTime;
  }

  // The same millisecond: the microseconds, then the id.
  const aMicros: string = microsecondsOf(a.at);
  const bMicros: string = microsecondsOf(b.at);

  if (aMicros !== bMicros) {
    return aMicros > bMicros;
  }

  return a.id > b.id;
}

export default class AgedStoredChecks {
  // Seams for tests: the runners, the clock, the cursor and the length.
  public static runQuery: AgedStoredChecksQueryRunner = async (
    sql: string,
    params: Array<unknown>,
  ): Promise<Array<Record<string, unknown>>> => {
    return (await DataMigrationService.getRepository().manager.query(
      sql,
      params,
    )) as Array<Record<string, unknown>>;
  };

  public static runStatement: AgedStoredChecksStatementRunner =
    runInOwnTransaction;

  public static now: () => Date = (): Date => {
    return new Date();
  };

  public static isBillingEnabled: () => boolean = (): boolean => {
    return IsBillingEnabled;
  };

  /*
   * How long this server keeps a check in full, as its master admin set
   * it: KEEP_EVERY_CHECK_IN_FULL for Forever, for empty, and where there
   * are no settings yet (a server whose first start has not made them).
   */
  public static readServerLength: () => Promise<number> =
    async (): Promise<number> => {
      const config: GlobalConfig | null = await GlobalConfigService.findOneById(
        {
          id: ObjectID.getZeroObjectID(),
          select: {
            fullCheckRetentionInDays: true,
          },
          props: {
            isRoot: true,
          },
        },
      );

      if (!config) {
        return KEEP_EVERY_CHECK_IN_FULL;
      }

      return readLogRetentionInDays(
        FULL_CHECK_RETENTION,
        config.getColumnValue(FULL_CHECK_RETENTION.column),
      );
    };

  // How long checks are kept in full: Cloud's own length where billing is on.
  public static async readKeptInFullForDays(): Promise<number> {
    if (this.isBillingEnabled()) {
      return CLOUD_FULL_CHECK_RETENTION_IN_DAYS;
    }

    return await this.readServerLength();
  }

  // Where a table's walk got to, or undefined to start at the oldest row.
  public static readCursor: (
    table: StoredLogTable,
  ) => Promise<AgedCheckCursor | undefined> = async (
    table: StoredLogTable,
  ): Promise<AgedCheckCursor | undefined> => {
    try {
      return readCursorText(
        await GlobalCache.getString(CURSOR_CACHE_NAMESPACE, table),
      );
    } catch (error) {
      logger.debug(
        `Aged stored checks: where the walk of ${table} got to could not be read from the cache; it starts at the oldest row.`,
      );
      logger.debug(error);
      return undefined;
    }
  };

  // Keeps where a table's walk got to, as far as the cache allows.
  public static saveCursor: (
    table: StoredLogTable,
    cursor: AgedCheckCursor,
  ) => Promise<void> = async (
    table: StoredLogTable,
    cursor: AgedCheckCursor,
  ): Promise<void> => {
    try {
      await GlobalCache.setString(
        CURSOR_CACHE_NAMESPACE,
        table,
        JSON.stringify(cursor),
        {
          expiresInSeconds: OneUptimeDate.getSecondsInDays(
            CURSOR_EXPIRES_IN_DAYS,
          ),
        },
      );
    } catch (error) {
      logger.debug(
        `Aged stored checks: where the walk of ${table} got to could not be kept in the cache; the next walk starts at the oldest row.`,
      );
      logger.debug(error);
    }
  };

  /*
   * Every table, in turn, as far as the time budget - and the job's deadline
   * - go. One table's failure is logged and the rest go on: it is tried
   * again next run.
   */
  public static async run(data?: {
    timeBudgetMs?: number | undefined;
    deadline?: JobDeadline | undefined;
    limits?: AgedStoredChecksLimits | undefined;
  }): Promise<AgedStoredChecksSummary> {
    const budgetMs: number = data?.timeBudgetMs ?? TRIM_TIME_BUDGET_MS;
    const limits: AgedStoredChecksLimits = data?.limits || DEFAULT_LIMITS;
    const startedAt: number = this.now().getTime();

    const isOutOfTime: () => boolean = (): boolean => {
      return (
        this.now().getTime() - startedAt >= budgetMs ||
        Boolean(data?.deadline?.hasPassed())
      );
    };

    const summary: AgedStoredChecksSummary = {
      keptInFullForDays: KEEP_EVERY_CHECK_IN_FULL,
      rowsTrimmed: 0,
      rowsReplacedByMarkers: 0,
      storedBytesBefore: 0,
      storedBytesAfter: 0,
      failedRows: 0,
      failedTables: 0,
      isCutShort: false,
      isLengthUnread: false,
    };

    try {
      summary.keptInFullForDays = await this.readKeptInFullForDays();
    } catch (error) {
      summary.isLengthUnread = true;
      logger.error(
        "Aged stored checks: how long checks are kept in full could not be read, so no check is trimmed this run.",
      );
      logger.error(error);
      return summary;
    }

    if (summary.keptInFullForDays === KEEP_EVERY_CHECK_IN_FULL) {
      return summary;
    }

    const before: Date = getCutoff(this.now(), summary.keptInFullForDays);

    for (const table of AGED_CHECK_TABLES) {
      if (isOutOfTime()) {
        summary.isCutShort = true;
        return summary;
      }

      try {
        const result: AgedChecksTableResult = await this.trimTable({
          table: table,
          before: before,
          keptInFullForDays: summary.keptInFullForDays,
          limits: limits,
          isOutOfTime: isOutOfTime,
        });

        summary.rowsTrimmed += result.rowsTrimmed;
        summary.rowsReplacedByMarkers += result.rowsReplacedByMarkers;
        summary.storedBytesBefore += result.storedBytesBefore;
        summary.storedBytesAfter += result.storedBytesAfter;
        summary.failedRows += result.failedRows;

        if (result.isCutShort) {
          summary.isCutShort = true;
          return summary;
        }
      } catch (error) {
        summary.failedTables += 1;
        logger.error(
          `Aged stored checks: trimming the checks kept in ${table}.${STORED_LOG_COLUMNS[table]} failed. It is tried again next run, from where its walk got to.`,
        );
        logger.error(error);
      }
    }

    return summary;
  }

  /*
   * One table's walk, from where it got to, a page at a time, until it
   * reaches the cutoff - which it keeps, for the next run to start at - or
   * the time budget runs out, or a row fails: then where it got to is kept,
   * and the next run starts there.
   */
  public static async trimTable(data: {
    table: StoredLogTable;
    before: Date;
    keptInFullForDays: number;
    limits?: AgedStoredChecksLimits | undefined;
    isOutOfTime?: (() => boolean) | undefined;
  }): Promise<AgedChecksTableResult> {
    const limits: AgedStoredChecksLimits = data.limits || DEFAULT_LIMITS;
    const isOutOfTime: () => boolean =
      data.isOutOfTime ||
      ((): boolean => {
        return false;
      });

    const result: AgedChecksTableResult = {
      table: data.table,
      rowsTrimmed: 0,
      rowsReplacedByMarkers: 0,
      storedBytesBefore: 0,
      storedBytesAfter: 0,
      failedRows: 0,
      isCaughtUp: false,
      isCutShort: false,
    };

    const cutoff: AgedCheckCursor = {
      at: data.before.toISOString(),
      id: ZERO_UUID,
    };

    let cursor: AgedCheckCursor | undefined = await this.readCursor(data.table);

    // A length made longer: the walk is past the cutoff, and waits there.
    if (cursor && !isCursorAfter(cutoff, cursor)) {
      result.isCaughtUp = true;
      return result;
    }

    for (;;) {
      if (isOutOfTime()) {
        result.isCutShort = true;
        return result;
      }

      const endStatement: StoredLogScreenshotsStatement = buildPageEndStatement(
        {
          table: data.table,
          before: data.before,
          after: cursor,
          pageSize: limits.scanPageSize,
        },
      );

      const endRows: Array<Record<string, unknown>> = await this.runQuery(
        endStatement.sql,
        endStatement.params,
      );

      const endId: string | undefined = readId(endRows[0]?.["id"]);
      const endAt: string | undefined = readTime(endRows[0]?.["at"]);
      const pageEnd: AgedCheckCursor | undefined =
        endId && endAt ? { at: endAt, id: endId } : undefined;

      if (endRows.length > 0 && !pageEnd) {
        throw new Error(
          `The end of a page of ${data.table} could not be read.`,
        );
      }

      const candidatesStatement: StoredLogScreenshotsStatement =
        buildPageCandidatesStatement({
          table: data.table,
          before: data.before,
          after: cursor,
          through: pageEnd,
        });

      const candidates: Array<AgedCheckCandidate> = readCandidates(
        await this.runQuery(
          candidatesStatement.sql,
          candidatesStatement.params,
        ),
      );

      // The last row every row up to which is done.
      let doneThrough: AgedCheckCursor | undefined = cursor;
      let hasFailed: boolean = false;
      let isCutShort: boolean = false;

      for (const candidate of candidates) {
        if (isOutOfTime()) {
          isCutShort = true;
          break;
        }

        const trim: { outcome: TrimOutcome; storedBytesAfter: number } =
          await this.trimRow({
            table: data.table,
            candidate: candidate,
            keptInFullForDays: data.keptInFullForDays,
            limits: limits,
          });

        if (trim.outcome === TrimOutcome.Failed) {
          result.failedRows += 1;
          hasFailed = true;
          break;
        }

        if (trim.outcome === TrimOutcome.Trimmed) {
          result.rowsTrimmed += 1;
        }

        if (trim.outcome === TrimOutcome.ReplacedByMarkers) {
          result.rowsReplacedByMarkers += 1;
        }

        if (
          trim.outcome === TrimOutcome.Trimmed ||
          trim.outcome === TrimOutcome.ReplacedByMarkers
        ) {
          result.storedBytesBefore += candidate.storedBytes;
          result.storedBytesAfter += trim.storedBytesAfter;
        }

        doneThrough = { at: candidate.at, id: candidate.id };

        // One row's work at a time: let the rest of the process run.
        await EventLoop.yieldToEventLoop();
      }

      if (hasFailed || isCutShort) {
        if (doneThrough && doneThrough !== cursor) {
          await this.saveCursor(data.table, doneThrough);
        }

        result.isCutShort = isCutShort;
        return result;
      }

      if (!pageEnd) {
        // Every row before the cutoff is done: the next run starts there.
        await this.saveCursor(data.table, cutoff);
        result.isCaughtUp = true;
        return result;
      }

      cursor = pageEnd;
      await this.saveCursor(data.table, cursor);
    }
  }

  /*
   * One row: trimmed in SQL, or, when Postgres cannot trim it within its
   * limits, replaced by the markers alone. Never throws: a failure is logged
   * and reported.
   */
  public static async trimRow(data: {
    table: StoredLogTable;
    candidate: AgedCheckCandidate;
    keptInFullForDays: number;
    limits?: AgedStoredChecksLimits | undefined;
  }): Promise<{ outcome: TrimOutcome; storedBytesAfter: number }> {
    const limits: AgedStoredChecksLimits = data.limits || DEFAULT_LIMITS;
    const column: string = STORED_LOG_COLUMNS[data.table];

    const written: (
      rows: Array<Record<string, unknown>>,
      outcome: TrimOutcome,
    ) => { outcome: TrimOutcome; storedBytesAfter: number } = (
      rows: Array<Record<string, unknown>>,
      outcome: TrimOutcome,
    ): { outcome: TrimOutcome; storedBytesAfter: number } => {
      if (rows.length === 0) {
        return { outcome: TrimOutcome.Skipped, storedBytesAfter: 0 };
      }

      const storedBytesAfter: number = Number(rows[0]?.["storedBytes"]);

      return {
        outcome: outcome,
        storedBytesAfter: Number.isFinite(storedBytesAfter)
          ? storedBytesAfter
          : 0,
      };
    };

    try {
      const statement: StoredLogScreenshotsStatement = buildTrimStatement({
        table: data.table,
        id: data.candidate.id,
        keptInFullForDays: data.keptInFullForDays,
      });

      return written(
        await this.runStatement({
          sql: statement.sql,
          params: statement.params,
          statementTimeoutMs: limits.statementTimeoutMs,
          lockTimeoutMs: limits.lockTimeoutMs,
        }),
        TrimOutcome.Trimmed,
      );
    } catch (error) {
      if (!isTooBigToTrim(error)) {
        logger.error(
          `Aged stored checks: trimming ${data.table}.${column} of row ${data.candidate.id} failed. It is tried again next run.`,
        );
        logger.error(error);
        return { outcome: TrimOutcome.Failed, storedBytesAfter: 0 };
      }

      logger.warn(
        `Aged stored checks: ${data.table}.${column} of row ${data.candidate.id} could not be trimmed within the database's limits, so it is replaced by a note that it was trimmed.`,
      );
    }

    try {
      const statement: StoredLogScreenshotsStatement =
        buildMarkersOnlyStatement({
          table: data.table,
          id: data.candidate.id,
          keptInFullForDays: data.keptInFullForDays,
        });

      return written(
        await this.runStatement({
          sql: statement.sql,
          params: statement.params,
          statementTimeoutMs: limits.statementTimeoutMs,
          lockTimeoutMs: limits.lockTimeoutMs,
        }),
        TrimOutcome.ReplacedByMarkers,
      );
    } catch (error) {
      logger.error(
        `Aged stored checks: replacing ${data.table}.${column} of row ${data.candidate.id} failed. It is tried again next run.`,
      );
      logger.error(error);
      return { outcome: TrimOutcome.Failed, storedBytesAfter: 0 };
    }
  }
}
