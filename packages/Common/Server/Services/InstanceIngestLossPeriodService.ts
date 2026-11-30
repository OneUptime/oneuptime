import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceIngestLossPeriod";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { RECEIVING_PERIOD_RETENTION_IN_DAYS } from "./InstanceReceivingPeriodService";
import { RECEIVING_GAP_THRESHOLD_MS } from "../../Utils/Telemetry/ReceivingGaps";

// A window that is read never returns more rows than this.
const MAX_PERIODS_PER_READ: number = 10_000;

/*
 * A stretch of time OneUptime received telemetry it could not store: from
 * the earliest arrival of a batch lost in it to the latest loss.
 */
export interface IngestLossPeriod {
  startedAt: Date;
  lastLostAt: Date;
}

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
   * starts a new one.
   *
   * One statement, using the database's clock, so any number of workers can
   * record losses at once without their own clocks splitting the timeline;
   * two that both start a stretch leave two that overlap, and readers merge
   * them. Returns true when it started a new stretch.
   */
  @CaptureSpan()
  public async recordLoss(earliestReceivedAt: Date): Promise<boolean> {
    const rows: Array<{ startedCount: number | string }> =
      await this.getRepository().manager.query(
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

    return Number(rows?.[0]?.startedCount || 0) > 0;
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

export default new Service();
