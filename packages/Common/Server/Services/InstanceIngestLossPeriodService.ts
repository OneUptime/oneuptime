import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceIngestLossPeriod";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import { RECEIVING_PERIOD_RETENTION_IN_DAYS } from "./InstanceReceivingPeriodService";
import { RECEIVING_GAP_THRESHOLD_MS } from "../../Utils/Telemetry/ReceivingGaps";
import {
  LostQueueJobs,
  TelemetryIngestLossReason,
  TelemetryIngestLossReasonCounts,
  isTelemetryIngestLossReason,
  readLostQueueJobs,
} from "../../Types/Telemetry/TelemetryIngestLossReason";

// A window that is read never returns more rows than this.
const MAX_PERIODS_PER_READ: number = 10_000;

/*
 * The most a stretch counts of anything: far past what any stretch loses,
 * and well inside a bigint, so adding to it never overflows the column.
 */
const MAX_COUNT: number = 1_000_000_000_000_000;

// Postgres's undefined_column: the columns a migration adds, before it has run.
const UNDEFINED_COLUMN: string = "42703";

/*
 * A stretch of time OneUptime received telemetry it could not store: from
 * the earliest arrival of a batch lost in it to the latest loss.
 */
export interface IngestLossPeriod {
  startedAt: Date;
  lastLostAt: Date;
}

/*
 * What one write lost (#12761): the batches - those ClickHouse refused, whose
 * bodies expired, or whose scrub rules could not be read - and how many times
 * each reason was recorded.
 */
export interface IngestLossCounts {
  lostBatches: number;
  reasons: TelemetryIngestLossReasonCounts;
  /*
   * The queues the queue's Valkey held jobs in when it lost what it held,
   * with how many each held at the last look before (#12773). Left out
   * when it held none, or they were not counted.
   */
  lostQueues?: LostQueueJobs | undefined;
}

/*
 * A stretch as OneUptime Health reads it: with how many batches were lost in
 * it, and why. Both null on a stretch recorded before they were kept. And
 * the queues that held jobs when the queue's Valkey lost them, when it
 * names any (#12773).
 */
export interface IngestLossStretch extends IngestLossPeriod {
  lostBatches: number | null;
  reasons: TelemetryIngestLossReasonCounts | null;
  lostQueues?: LostQueueJobs | undefined;
}

/*
 * What a read of the stretches asks for: all of it, then, on a database
 * whose migrations have not added a column yet, less what they add, newest
 * first.
 */
const STRETCH_COLUMNS: ReadonlyArray<string> = [
  `"startedAt", "lastLostAt", "lostBatches", "reasons", "lostQueues"`,
  `"startedAt", "lastLostAt", "lostBatches", "reasons"`,
  `"startedAt", "lastLostAt"`,
];

/*
 * The ledger of telemetry OneUptime answered 2xx and then lost
 * (InstanceIngestLossPeriod; written by TelemetryIngestLoss, read by
 * ReceivingCoverage).
 */
export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Batches that reached OneUptime from `earliestReceivedAt` on were lost
   * just now. Extends the current stretch - one a loss was recorded in
   * within RECEIVING_GAP_THRESHOLD_MS - back to them and up to now, or
   * starts a new one, adding what they were (`counts`, #12761) to what the
   * stretch already counts. A stretch begun without a count of its batches
   * (recorded before they were kept) keeps none, as any number would leave
   * out what it lost before; its reasons are still added. While an update
   * rolls out, a process still running the earlier version extends a stretch
   * without adding to its counts, so they can fall short then, never over.
   *
   * One statement, using the database's clock, so any number of workers can
   * record losses at once without their own clocks splitting the timeline;
   * two that both start a stretch leave two that overlap, and readers merge
   * them. Returns true when it started a new stretch.
   *
   * On a database whose migrations have not added the counts yet (a process
   * that started without waiting for them), the stretch is still recorded,
   * without them: it is what keeps monitors from paging for this time.
   */
  @CaptureSpan()
  public async recordLoss(
    earliestReceivedAt: Date,
    counts?: IngestLossCounts | undefined,
  ): Promise<boolean> {
    let rows: Array<{ startedCount: number | string }>;

    try {
      rows = await this.getRepository().manager.query(
        `WITH "fresh" AS (
          SELECT "_id" FROM "InstanceIngestLossPeriod"
          WHERE "deletedAt" IS NULL
            AND "lastLostAt" >= now() - make_interval(secs => $2)
          ORDER BY "lastLostAt" DESC
          LIMIT 1
        ), "extended" AS (
          UPDATE "InstanceIngestLossPeriod" AS "period"
          SET "startedAt" = LEAST("period"."startedAt", $1::timestamptz),
              "lastLostAt" = GREATEST("period"."lastLostAt", now()),
              "lostBatches" = CASE
                WHEN $3::bigint IS NULL OR "period"."lostBatches" IS NULL
                  THEN "period"."lostBatches"
                ELSE LEAST(
                  "period"."lostBatches"::numeric + $3::numeric,
                  $5::numeric
                )::bigint
              END,
              "reasons" = CASE
                WHEN $4::jsonb IS NULL THEN "period"."reasons"
                ELSE (
                  SELECT COALESCE(
                    jsonb_object_agg("counted"."reason", "counted"."count"),
                    '{}'::jsonb
                  )
                  FROM (
                    SELECT "each"."key" AS "reason",
                      LEAST(SUM("each"."value"), $5::numeric)::bigint AS "count"
                    FROM (
                      SELECT "key", "value"::numeric AS "value"
                      FROM jsonb_each_text(COALESCE("period"."reasons", '{}'::jsonb))
                      WHERE "value" ~ '^[0-9]{1,16}$'
                      UNION ALL
                      SELECT "key", "value"::numeric AS "value"
                      FROM jsonb_each_text($4::jsonb)
                      WHERE "value" ~ '^[0-9]{1,16}$'
                    ) AS "each"
                    GROUP BY "each"."key"
                  ) AS "counted"
                )
              END,
              "updatedAt" = now()
          FROM "fresh"
          WHERE "period"."_id" = "fresh"."_id"
          RETURNING "period"."_id"
        ), "started" AS (
          INSERT INTO "InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "lostBatches", "reasons", "version")
          SELECT LEAST($1::timestamptz, now()), now(), $3::bigint, $4::jsonb, 1
          WHERE NOT EXISTS (SELECT 1 FROM "extended")
          RETURNING "_id"
        )
        SELECT (SELECT COUNT(*) FROM "started")::int AS "startedCount"`,
        [
          earliestReceivedAt,
          RECEIVING_GAP_THRESHOLD_MS / 1000,
          counts ? clampCount(counts.lostBatches) : null,
          counts ? JSON.stringify(toReasonCounts(counts.reasons)) : null,
          MAX_COUNT,
        ],
      );
    } catch (err) {
      if (!isUndefinedColumn(err)) {
        throw err;
      }

      logger.warn(
        "InstanceIngestLossPeriod: the counts of lost telemetry are not in the database yet (its migrations have not run), so this stretch is recorded without them.",
      );

      rows = await this.recordLossWithoutCounts(earliestReceivedAt);
    }

    await this.recordLostQueues(counts?.lostQueues);

    return Number(rows?.[0]?.startedCount || 0) > 0;
  }

  /*
   * Names, on the stretch just recorded, the queues the queue's Valkey held
   * jobs in when it lost what it held (#12773): the most each was seen to
   * hold, joined with what the stretch names already - every process that
   * saw the loss names the same jobs. A statement of its own, after the
   * stretch's, which never fails the recording: the stretch is what keeps
   * monitors from paging, and a recording tried again would count its
   * batches twice. On a database whose migrations have not added the column
   * yet, the stretch names none.
   */
  private async recordLostQueues(
    lostQueues: LostQueueJobs | null | undefined,
  ): Promise<void> {
    const jobs: LostQueueJobs | null = readLostQueueJobs(lostQueues);

    if (!jobs) {
      return;
    }

    try {
      await this.getRepository().manager.query(
        `UPDATE "InstanceIngestLossPeriod" AS "period"
        SET "lostQueues" = (
            SELECT jsonb_object_agg("kept"."queue", "kept"."jobs")
            FROM (
              SELECT "each"."key" AS "queue",
                LEAST(MAX("each"."value"), $2::numeric)::bigint AS "jobs"
              FROM (
                SELECT "key", "value"::numeric AS "value"
                FROM jsonb_each_text(
                  CASE WHEN jsonb_typeof("period"."lostQueues") = 'object'
                    THEN "period"."lostQueues"
                    ELSE '{}'::jsonb
                  END
                )
                WHERE "value" ~ '^[0-9]{1,16}$'
                UNION ALL
                SELECT "key", "value"::numeric AS "value"
                FROM jsonb_each_text($1::jsonb)
                WHERE "value" ~ '^[0-9]{1,16}$'
              ) AS "each"
              GROUP BY "each"."key"
            ) AS "kept"
          ),
          "updatedAt" = now()
        WHERE "period"."_id" = (
          SELECT "_id" FROM "InstanceIngestLossPeriod"
          WHERE "deletedAt" IS NULL
            AND "lastLostAt" >= now() - make_interval(secs => $3)
          ORDER BY "lastLostAt" DESC
          LIMIT 1
        )`,
        [JSON.stringify(jobs), MAX_COUNT, RECEIVING_GAP_THRESHOLD_MS / 1000],
      );
    } catch (err) {
      if (isUndefinedColumn(err)) {
        logger.warn(
          "InstanceIngestLossPeriod: the queues a loss took jobs from are not in the database yet (its migrations have not run), so this stretch does not name them.",
        );
        return;
      }

      logger.error(
        "InstanceIngestLossPeriod: could not name the queues this stretch lost jobs from; the stretch itself is recorded.",
      );
      logger.error(err);
    }
  }

  // recordLoss as it was before the counts were kept.
  private async recordLossWithoutCounts(
    earliestReceivedAt: Date,
  ): Promise<Array<{ startedCount: number | string }>> {
    return await this.getRepository().manager.query(
      `WITH "fresh" AS (
        SELECT "_id" FROM "InstanceIngestLossPeriod"
        WHERE "deletedAt" IS NULL
          AND "lastLostAt" >= now() - make_interval(secs => $2)
        ORDER BY "lastLostAt" DESC
        LIMIT 1
      ), "extended" AS (
        UPDATE "InstanceIngestLossPeriod" AS "period"
        SET "startedAt" = LEAST("period"."startedAt", $1::timestamptz),
            "lastLostAt" = GREATEST("period"."lastLostAt", now()),
            "updatedAt" = now()
        FROM "fresh"
        WHERE "period"."_id" = "fresh"."_id"
        RETURNING "period"."_id"
      ), "started" AS (
        INSERT INTO "InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "version")
        SELECT LEAST($1::timestamptz, now()), now(), 1
        WHERE NOT EXISTS (SELECT 1 FROM "extended")
        RETURNING "_id"
      )
      SELECT (SELECT COUNT(*) FROM "started")::int AS "startedCount"`,
      [earliestReceivedAt, RECEIVING_GAP_THRESHOLD_MS / 1000],
    );
  }

  // The stretches that overlap [startsAt, endsAt], oldest first.
  @CaptureSpan()
  public async readLossPeriods(data: {
    startsAt: Date;
    endsAt: Date;
  }): Promise<Array<IngestLossPeriod>> {
    const rows: Array<{
      startedAt: Date | string;
      lastLostAt: Date | string;
    }> = await this.getRepository().manager.query(
      `SELECT "startedAt", "lastLostAt" FROM "InstanceIngestLossPeriod"
        WHERE "deletedAt" IS NULL AND "lastLostAt" >= $1 AND "startedAt" <= $2
        ORDER BY "startedAt" ASC
        LIMIT ${MAX_PERIODS_PER_READ}`,
      [data.startsAt, data.endsAt],
    );

    const periods: Array<IngestLossPeriod> = [];

    for (const row of rows || []) {
      const startedAt: Date | null = toDate(row.startedAt);
      const lastLostAt: Date | null = toDate(row.lastLostAt);

      if (startedAt && lastLostAt) {
        periods.push({ startedAt, lastLostAt });
      }
    }

    return periods;
  }

  /*
   * The stretches that overlap [startsAt, endsAt], oldest first, with what
   * was lost in each: what OneUptime Health shows (#12761), and the queues
   * a loss of the queue's Valkey took jobs from (#12773). Past the limit,
   * the newest are kept. On a database whose migrations have not added
   * those yet, the stretches without them (STRETCH_COLUMNS).
   * ReceivingCoverage reads readLossPeriods, which never asks for them.
   */
  @CaptureSpan()
  public async readLossStretches(data: {
    startsAt: Date;
    endsAt: Date;
  }): Promise<Array<IngestLossStretch>> {
    let rows: Array<{
      startedAt: Date | string;
      lastLostAt: Date | string;
      lostBatches?: number | string | null;
      reasons?: unknown;
      lostQueues?: unknown;
    }> = [];

    for (let index: number = 0; index < STRETCH_COLUMNS.length; index++) {
      try {
        rows = await this.getRepository().manager.query(
          `SELECT ${STRETCH_COLUMNS[index]} FROM "InstanceIngestLossPeriod"
            WHERE "deletedAt" IS NULL AND "lastLostAt" >= $1 AND "startedAt" <= $2
            ORDER BY "startedAt" DESC
            LIMIT ${MAX_PERIODS_PER_READ}`,
          [data.startsAt, data.endsAt],
        );
        break;
      } catch (err) {
        if (!isUndefinedColumn(err) || index === STRETCH_COLUMNS.length - 1) {
          throw err;
        }
      }
    }

    const stretches: Array<IngestLossStretch> = [];

    // Read newest first, so a window with more than the limit keeps its latest.
    for (const row of [...(rows || [])].reverse()) {
      const startedAt: Date | null = toDate(row.startedAt);
      const lastLostAt: Date | null = toDate(row.lastLostAt);
      const lostQueues: LostQueueJobs | null = readLostQueueJobs(
        row.lostQueues,
      );

      if (startedAt && lastLostAt) {
        stretches.push({
          startedAt,
          lastLostAt,
          lostBatches: toCount(row.lostBatches),
          reasons: readReasonCounts(row.reasons),
          ...(lostQueues ? { lostQueues } : {}),
        });
      }
    }

    return stretches;
  }

  /*
   * Drops stretches that ended longer ago than the receiving ledger keeps
   * its own (RECEIVING_PERIOD_RETENTION_IN_DAYS). Returns how many.
   */
  @CaptureSpan()
  public async pruneOldPeriods(): Promise<number> {
    const rows: Array<{ deletedCount: number | string }> =
      await this.getRepository().manager.query(
        `WITH "deleted" AS (
          DELETE FROM "InstanceIngestLossPeriod"
          WHERE "lastLostAt" < now() - make_interval(days => $1)
          RETURNING "_id"
        )
        SELECT COUNT(*)::int AS "deletedCount" FROM "deleted"`,
        [RECEIVING_PERIOD_RETENTION_IN_DAYS],
      );

    return Number(rows?.[0]?.deletedCount || 0);
  }
}

function toDate(value: Date | string | null | undefined): Date | null {
  if (value === null || value === undefined) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);
  return Number.isFinite(date.getTime()) ? date : null;
}

// A count as the ledger keeps it: a whole number, at least 0, at most MAX_COUNT.
function clampCount(value: number): number {
  return Number.isFinite(value) && value > 0
    ? Math.min(Math.floor(value), MAX_COUNT)
    : 0;
}

// Only the reasons there are, each with its count.
function toReasonCounts(
  counts: TelemetryIngestLossReasonCounts,
): Record<string, number> {
  const reasons: Record<string, number> = {};

  for (const reason of Object.values(TelemetryIngestLossReason)) {
    const count: number = clampCount(Number(counts?.[reason]));

    if (count > 0) {
      reasons[reason] = count;
    }
  }

  return reasons;
}

// A count read back: null when there is none (a stretch from before they were kept).
function toCount(value: unknown): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const count: number = Number(value);

  return Number.isFinite(count) && count >= 0 ? Math.floor(count) : null;
}

// The reasons read back, each one a reason there is: null when there are none.
function readReasonCounts(
  value: unknown,
): TelemetryIngestLossReasonCounts | null {
  const object: unknown =
    typeof value === "string" ? safeJsonParse(value) : value;

  if (!object || typeof object !== "object" || Array.isArray(object)) {
    return null;
  }

  const reasons: TelemetryIngestLossReasonCounts = {};

  for (const [key, count] of Object.entries(
    object as Record<string, unknown>,
  )) {
    const read: number | null = toCount(count);

    if (isTelemetryIngestLossReason(key) && read !== null && read > 0) {
      reasons[key] = read;
    }
  }

  return reasons;
}

function safeJsonParse(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

// Whether Postgres said a column the statement names is not there.
function isUndefinedColumn(err: unknown): boolean {
  const error: { code?: unknown; driverError?: { code?: unknown } } | null =
    err && typeof err === "object"
      ? (err as { code?: unknown; driverError?: { code?: unknown } })
      : null;

  return (
    error?.code === UNDEFINED_COLUMN ||
    error?.driverError?.code === UNDEFINED_COLUMN
  );
}

export default new Service();
