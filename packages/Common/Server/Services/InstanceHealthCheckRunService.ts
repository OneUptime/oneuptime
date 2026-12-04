import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceHealthCheckRun";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  InstallationHealthCheckSample,
  INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS,
} from "../../Types/InstallationHealth/InstallationHealthHistory";
import ObjectID from "../../Types/ObjectID";

/*
 * The checks of OneUptime Health the Workers ran (#12786): one row each,
 * written by InstanceHealth:RecordFindings, read for the daily score, the
 * stretches nothing checked and whether the Workers still record.
 */

// At most this many checks in one read: 90 days of one every 5 minutes, and room.
const MAX_CHECKS_PER_READ: number = 40_000;

export interface InstanceHealthCheckRunRead {
  // The checks in the window, oldest first.
  samples: Array<InstallationHealthCheckSample>;
  // The oldest and newest check kept; null before the first.
  firstCheckAt: Date | null;
  lastCheckAt: Date | null;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  public async recordRun(data: InstallationHealthCheckSample): Promise<void> {
    await this.getRepository().manager.query(
      `INSERT INTO "InstanceHealthCheckRun" ("_id", "checkedAt", "fixCount",
          "warnCount", "isComplete", "version")
        VALUES ($1, $2, $3, $4, $5, 1)`,
      [
        ObjectID.generateTimeOrdered().toString(),
        data.checkedAt,
        Math.max(0, Math.floor(data.fixCount)),
        Math.max(0, Math.floor(data.warnCount)),
        data.isComplete,
      ],
    );
  }

  // The checks from `from` to `to`, and the oldest and newest kept.
  @CaptureSpan()
  public async readRuns(data: {
    from: Date;
    to: Date;
  }): Promise<InstanceHealthCheckRunRead> {
    const rows: Array<{
      checkedAt: Date | string;
      fixCount: number | string | null;
      warnCount: number | string | null;
      isComplete: boolean | null;
    }> = await this.getRepository().manager.query(
      `SELECT "checkedAt", "fixCount", "warnCount", "isComplete"
        FROM "InstanceHealthCheckRun"
        WHERE "deletedAt" IS NULL
          AND "checkedAt" >= $1 AND "checkedAt" <= $2
        ORDER BY "checkedAt" ASC
        LIMIT ${MAX_CHECKS_PER_READ}`,
      [data.from, data.to],
    );

    const summary: Array<{
      firstCheckAt: Date | string | null;
      lastCheckAt: Date | string | null;
    }> = await this.getRepository().manager.query(
      `SELECT MIN("checkedAt") AS "firstCheckAt", MAX("checkedAt") AS "lastCheckAt"
        FROM "InstanceHealthCheckRun"
        WHERE "deletedAt" IS NULL`,
    );

    const samples: Array<InstallationHealthCheckSample> = [];

    for (const row of rows || []) {
      const checkedAt: Date | null = toDate(row.checkedAt);

      if (!checkedAt) {
        continue;
      }

      samples.push({
        checkedAt: checkedAt,
        fixCount: toCount(row.fixCount),
        warnCount: toCount(row.warnCount),
        isComplete: row.isComplete !== false,
      });
    }

    return {
      samples: samples,
      firstCheckAt: toDate(summary?.[0]?.firstCheckAt),
      lastCheckAt: toDate(summary?.[0]?.lastCheckAt),
    };
  }

  // Drops the checks older than the retention. Returns how many.
  @CaptureSpan()
  public async pruneOldRuns(): Promise<number> {
    const rows: Array<{ deletedCount: number | string }> =
      await this.getRepository().manager.query(
        `WITH "deleted" AS (
          DELETE FROM "InstanceHealthCheckRun"
          WHERE "checkedAt" < now() - make_interval(days => $1)
          RETURNING "_id"
        )
        SELECT COUNT(*)::int AS "deletedCount" FROM "deleted"`,
        [INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS],
      );

    return Number(rows?.[0]?.deletedCount || 0);
  }
}

function toCount(value: number | string | null | undefined): number {
  const count: number = Number(value);
  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
}

function toDate(value: Date | string | null | undefined): Date | null {
  if (value === null || value === undefined) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);
  return Number.isFinite(date.getTime()) ? date : null;
}

export default new Service();
