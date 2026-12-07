import ObjectID from "../../../Types/ObjectID";
import {
  DETECTION_EVALUATION_DELAY_IN_SECONDS,
  DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
} from "../../../Types/SecurityEvent/DetectionFindingConstants";
import { THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES } from "../../../Types/SecurityEvent/ThreatIntelConstants";
import SecurityDataArrivals, {
  SecurityDataArrivalsRead,
} from "./SecurityDataArrivals";

/*
 * THE SECURITY CRONS' ONE READ EACH (#12148).
 *
 * Every minute the security crons put the projects with work in their
 * pipelines' lines (SecurityProjectWork). Six of them read every enabled row
 * of their table in the instance, a page of whole rows at a time, only to
 * collect the projects - the feeds' and the rules' then kept the due ones in
 * memory. Each now asks Postgres for the projects themselves, in one
 * statement:
 *
 *  - the four that read what arrives - the "Your logs" scan, the telemetry
 *    scan, the forwarding and the threat intel matching - read each project
 *    with what its turns read through and when its last turn ran, so the
 *    cron lines up only the projects something arrived for since
 *    (SecurityDataArrivals.isTurnDue);
 *  - the feeds' polling and the detection rules read the projects with
 *    something due, the due check in SQL: the same as getDetectionRuleDueTime
 *    and getThreatIntelFeedDueTime. A project's turn of the detection rules
 *    then reads its due rules alone, by the same check (#12382).
 *
 * Every statement reads live rows only ("deletedAt" IS NULL), as the reads
 * they replace did.
 */

// What a project's turns have read, from one statement's row.
export interface SecurityProjectWatermark {
  projectId: string;
  // The telemetry scan's kind of source; null for the other pipelines.
  kind: string | null;
  /*
   * What its turns read through - arrivals up to this are read - the oldest
   * of its enabled rows'. Null when one of them has not been read yet.
   */
  readThrough: Date | null;
  // When its last turn ran: the oldest of its rows'. Null when one never had one.
  lastTurnAt: Date | null;
}

export interface SecurityProjectsStatement {
  sql: string;
  params: Array<unknown>;
}

/*
 * A cursor as the scans and the forwarding write it - Date.toISOString(),
 * always UTC and always this wide - so the oldest is the least as text.
 * Anything else reads as not read yet: the project is due.
 */
const ISO_CURSOR_PATTERN: string = `^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$`;

// Where a row's turns read through: a date column, or a cursor column of text.
type ReadThroughColumn =
  | { date: string; cursor?: undefined }
  | { cursor: string; date?: undefined };

/*
 * One row per project - and kind, with `kind` - of a table's enabled rows:
 * the oldest of what they read through and of their last turns, or NULL
 * when one row has none.
 */
function buildWatermarksStatement(data: {
  table: string;
  readThrough: ReadThroughColumn;
  lastTurnColumn: string;
  kind?: { kinds: Array<string> } | undefined;
}): SecurityProjectsStatement {
  const kindColumn: string = data.kind ? `"kind"` : `NULL`;
  const readThrough: string = data.readThrough.cursor
    ? `(CASE WHEN "${data.readThrough.cursor}" ~ '${ISO_CURSOR_PATTERN}' THEN "${data.readThrough.cursor}" END)`
    : `"${data.readThrough.date}"`;

  return {
    sql: `SELECT "projectId", ${kindColumn} AS "kind",
  CASE WHEN bool_or(${readThrough} IS NULL) THEN NULL ELSE min(${readThrough}) END AS "readThrough",
  CASE WHEN bool_or("${data.lastTurnColumn}" IS NULL) THEN NULL ELSE min("${data.lastTurnColumn}") END AS "lastTurnAt"
FROM "${data.table}"
WHERE "isEnabled" = true AND "deletedAt" IS NULL${
      data.kind ? ` AND "kind" = ANY($1::text[])` : ""
    }
GROUP BY "projectId"${data.kind ? `, "kind"` : ""}`,
    params: data.kind ? [data.kind.kinds] : [],
  };
}

// The projects with an enabled "Your logs" source: what their scans read through.
export function buildLogScanProjectsStatement(): SecurityProjectsStatement {
  return buildWatermarksStatement({
    table: "SecurityLogSource",
    readThrough: { cursor: "cursor" },
    lastTurnColumn: "lastScannedAt",
  });
}

// The projects with an enabled source of these kinds, by kind: what their scans read through.
export function buildTelemetryScanProjectsStatement(
  kinds: Array<string>,
): SecurityProjectsStatement {
  return buildWatermarksStatement({
    table: "SecurityTelemetrySource",
    readThrough: { cursor: "cursor" },
    lastTurnColumn: "lastScannedAt",
    kind: { kinds },
  });
}

// The projects with an enabled destination: what their sends read through.
export function buildForwardProjectsStatement(): SecurityProjectsStatement {
  return buildWatermarksStatement({
    table: "SecurityEventDestination",
    readThrough: { cursor: "cursor" },
    lastTurnColumn: "lastAttemptAt",
  });
}

/*
 * The projects with an enabled feed: where their matching got to. A feed's
 * check reads the events from its last check on (by when they happened,
 * which is about when they arrived), so that is both what it read through
 * and when it last ran.
 */
export function buildIntelMatchProjectsStatement(): SecurityProjectsStatement {
  return buildWatermarksStatement({
    table: "ThreatIntelFeed",
    readThrough: { date: "lastEvaluatedAt" },
    lastTurnColumn: "lastEvaluatedAt",
  });
}

/*
 * The projects with an enabled feed due a poll at `now`: one never polled,
 * or polled its interval ago - a whole number of minutes, at least one, the
 * default when unset (getThreatIntelFeedDueTime).
 */
export function buildDueFeedProjectsStatement(
  now: Date,
): SecurityProjectsStatement {
  return {
    sql: `SELECT DISTINCT "projectId" FROM "ThreatIntelFeed"
WHERE "isEnabled" = true AND "deletedAt" IS NULL
  AND ("lastPolledAt" IS NULL
    OR "lastPolledAt" + GREATEST(1, COALESCE(NULLIF("pollIntervalInMinutes", 0), $2::integer)) * interval '1 minute' <= $1::timestamptz)`,
    params: [now.toISOString(), THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES],
  };
}

/*
 * An enabled scheduled rule due at $1, the clock rules are due by: one
 * interval after its last run (at once for a rule that never ran), and,
 * while its last run failed, no sooner than its retry - its interval after
 * the failure, $2 minutes at most, less the evaluation delay of $3 seconds
 * (getDetectionRuleDueTime, #10490). A real-time rule has no interval. The
 * cron's statement and a project turn's ask the same.
 */
function getDueRuleCondition(): string {
  const interval: string = `GREATEST(1, COALESCE(NULLIF("evaluationIntervalInMinutes", 0), 1))`;

  return `"isEnabled" = true AND "isRealTime" = false AND "deletedAt" IS NULL
  AND GREATEST(
    CASE WHEN "lastEvaluatedAt" IS NULL THEN '-infinity'::timestamptz
      ELSE "lastEvaluatedAt" + ${interval} * interval '1 minute' END,
    CASE WHEN "lastFailedAt" IS NULL THEN '-infinity'::timestamptz
      ELSE "lastFailedAt" + LEAST(${interval}, $2::integer) * interval '1 minute' - $3::integer * interval '1 second' END
  ) <= $1::timestamptz`;
}

function getDueRuleParams(now: Date): Array<unknown> {
  return [
    now.toISOString(),
    DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
    DETECTION_EVALUATION_DELAY_IN_SECONDS,
  ];
}

// The projects with an enabled scheduled rule due at `now` (getDueRuleCondition).
export function buildDueRuleProjectsStatement(
  now: Date,
): SecurityProjectsStatement {
  return {
    sql: `SELECT DISTINCT "projectId" FROM "DetectionRule"
WHERE ${getDueRuleCondition()}`,
    params: getDueRuleParams(now),
  };
}

/*
 * A project's enabled scheduled rules due at `now`, by the cron's own
 * condition (#12382): of each, what a turn needs to put them in order and
 * read their exceptions. A rule that is not due is not read at all, and a
 * due rule's YAML is read once, by its run, under its lock.
 */
export function buildDueRulesOfProjectStatement(
  projectId: ObjectID,
  now: Date,
): SecurityProjectsStatement {
  return {
    sql: `SELECT "_id", "evaluationIntervalInMinutes", "lastEvaluatedAt", "evaluatingUntil", "lastFailedAt" FROM "DetectionRule"
WHERE "projectId" = $4 AND ${getDueRuleCondition()}
ORDER BY "_id"`,
    params: [...getDueRuleParams(now), projectId.toString()],
  };
}

// A scheduled rule a turn runs, as its due rules statement reads it.
export interface SecurityDueRule {
  id: string;
  evaluationIntervalInMinutes: number | null;
  lastEvaluatedAt: Date | null;
  evaluatingUntil: Date | null;
  lastFailedAt: Date | null;
}

function readDate(value: unknown): Date | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const date: Date =
    value instanceof Date ? value : new Date(value as string | number);

  return Number.isNaN(date.getTime()) ? null : date;
}

function readRows(rows: unknown): Array<Record<string, unknown>> {
  return Array.isArray(rows) ? (rows as Array<Record<string, unknown>>) : [];
}

// A due rules statement's rows, in order; a row whose id is not one is dropped.
export function readDueRules(rows: unknown): Array<SecurityDueRule> {
  return readRows(rows)
    .filter((row: Record<string, unknown>): boolean => {
      return ObjectID.isValidUUID(String(row["_id"] || ""));
    })
    .map((row: Record<string, unknown>): SecurityDueRule => {
      const interval: unknown = row["evaluationIntervalInMinutes"];

      return {
        id: String(row["_id"]),
        evaluationIntervalInMinutes:
          interval === null ||
          interval === undefined ||
          !Number.isFinite(Number(interval))
            ? null
            : Number(interval),
        lastEvaluatedAt: readDate(row["lastEvaluatedAt"]),
        evaluatingUntil: readDate(row["evaluatingUntil"]),
        lastFailedAt: readDate(row["lastFailedAt"]),
      };
    });
}

// A watermarks statement's rows; a row whose project id is not one is dropped.
export function readWatermarks(rows: unknown): Array<SecurityProjectWatermark> {
  return readRows(rows)
    .filter((row: Record<string, unknown>): boolean => {
      return ObjectID.isValidUUID(String(row["projectId"] || ""));
    })
    .map((row: Record<string, unknown>): SecurityProjectWatermark => {
      return {
        projectId: String(row["projectId"]),
        kind: typeof row["kind"] === "string" ? row["kind"] : null,
        readThrough: readDate(row["readThrough"]),
        lastTurnAt: readDate(row["lastTurnAt"]),
      };
    });
}

// A projects statement's rows, as project ids; one that is not one is dropped.
export function readProjectIds(rows: unknown): Array<ObjectID> {
  return readRows(rows)
    .map((row: Record<string, unknown>): string => {
      return String(row["projectId"] || "");
    })
    .filter((projectId: string): boolean => {
      return ObjectID.isValidUUID(projectId);
    })
    .map((projectId: string): ObjectID => {
      return new ObjectID(projectId);
    });
}

/*
 * The projects of these watermarks with something to read: those a turn is
 * due for, by the stamps of the table each one's rows read
 * (SecurityDataArrivals.isTurnDue). A project with rows of several kinds
 * is due when one of them is. One round trip to Valkey per table.
 */
export async function projectsWithTurnsDue(data: {
  watermarks: Array<SecurityProjectWatermark>;
  // The table a watermark's turns read, by its kind (null: the pipeline's one table).
  tableOf: (kind: string | null) => string | null;
  now: Date;
}): Promise<Array<ObjectID>> {
  const projectsByTable: Map<string, Set<string>> = new Map();

  for (const watermark of data.watermarks) {
    const table: string | null = data.tableOf(watermark.kind);

    if (!table) {
      continue;
    }

    let projectIds: Set<string> | undefined = projectsByTable.get(table);

    if (!projectIds) {
      projectIds = new Set<string>();
      projectsByTable.set(table, projectIds);
    }

    projectIds.add(watermark.projectId);
  }

  const arrivalsByTable: Map<string, SecurityDataArrivalsRead | null> =
    new Map();

  for (const [table, projectIds] of projectsByTable) {
    arrivalsByTable.set(
      table,
      await SecurityDataArrivals.read(table, Array.from(projectIds)),
    );
  }

  const due: Set<string> = new Set<string>();

  for (const watermark of data.watermarks) {
    const table: string | null = data.tableOf(watermark.kind);

    // A kind of source this pipeline does not read has no turn of it.
    if (!table || due.has(watermark.projectId)) {
      continue;
    }

    if (
      SecurityDataArrivals.isTurnDue({
        arrivals: arrivalsByTable.get(table) || null,
        projectId: watermark.projectId,
        readThrough: watermark.readThrough,
        lastTurnAt: watermark.lastTurnAt,
        now: data.now,
      })
    ) {
      due.add(watermark.projectId);
    }
  }

  return Array.from(due).map((projectId: string): ObjectID => {
    return new ObjectID(projectId);
  });
}
