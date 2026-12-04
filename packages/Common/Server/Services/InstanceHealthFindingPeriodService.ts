import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceHealthFindingPeriod";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthFindingKind,
  InstallationHealthHistoryPeriod,
  InstallationHealthOpenPeriod,
  INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS,
  isInstallationHealthLevel,
} from "../../Types/InstallationHealth/InstallationHealthHistory";
import ObjectID from "../../Types/ObjectID";

/*
 * The periods of OneUptime Health's findings (#12786): written by the
 * Workers' InstanceHealth:RecordFindings under its lease, read by
 * GET /admin/health/findings-history and the support bundle.
 *
 * Plain SQL, as the receiving ledger's: each change says exactly which row
 * it may touch - an open period, never one that closed - and a period opens
 * only while none of its key is open (the partial unique index), so a
 * second writer could never record the same change twice even without the
 * lease.
 */

type PeriodRow = {
  _id: string;
  findingKey: string;
  findingId: string | null;
  level: string;
  lastLevel: string | null;
  openedAt: Date | string;
  lastSeenAt: Date | string;
  clearedAt: Date | string | null;
  closedAt: Date | string | null;
  checkCount: number | string | null;
  clearCheckCount: number | string | null;
  worstFinding?: unknown;
  lastFinding?: unknown;
};

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  // Every period still open, oldest first.
  @CaptureSpan()
  public async readOpenPeriods(): Promise<Array<InstallationHealthOpenPeriod>> {
    const rows: Array<PeriodRow> = await this.getRepository().manager.query(
      `SELECT "_id", "findingKey", "findingId", "level", "lastLevel",
          "openedAt", "lastSeenAt", "clearedAt", "closedAt", "checkCount",
          "clearCheckCount", "lastFinding"
        FROM "InstanceHealthFindingPeriod"
        WHERE "closedAt" IS NULL AND "deletedAt" IS NULL
        ORDER BY "openedAt" ASC`,
    );

    const periods: Array<InstallationHealthOpenPeriod> = [];

    for (const row of rows || []) {
      const openedAt: Date | null = toDate(row.openedAt);

      if (!openedAt || typeof row.findingKey !== "string") {
        continue;
      }

      periods.push({
        id: String(row._id),
        findingKey: row.findingKey,
        level: isInstallationHealthLevel(row.level)
          ? row.level
          : InstallationHealthLevel.Warn,
        checkCount: toCount(row.checkCount),
        clearCheckCount: toCount(row.clearCheckCount),
        clearedAt: toDate(row.clearedAt),
        openedAt: openedAt,
        lastFinding: toFinding(row.lastFinding),
      });
    }

    return periods;
  }

  /*
   * Opens a period of a finding no period is open for. False when one is
   * open already: another writer opened it first.
   */
  @CaptureSpan()
  public async openPeriod(data: {
    findingKey: string;
    kind: string;
    finding: InstallationHealthFinding;
    checkedAt: Date;
  }): Promise<boolean> {
    const finding: string = JSON.stringify(data.finding);
    const rows: Array<{ _id: string }> =
      await this.getRepository().manager.query(
        `INSERT INTO "InstanceHealthFindingPeriod" ("_id", "findingKey",
          "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
          "checkCount", "clearCheckCount", "worstFinding", "lastFinding",
          "version")
        VALUES ($1, $2, $3, $4, $4, $5, $5, 1, 0, $6::jsonb, $6::jsonb, 1)
        ON CONFLICT ("findingKey")
          WHERE "closedAt" IS NULL AND "deletedAt" IS NULL
          DO NOTHING
        RETURNING "_id"`,
        [
          ObjectID.generate().toString(),
          data.findingKey,
          data.kind,
          data.finding.level,
          data.checkedAt,
          finding,
        ],
      );

    return (rows || []).length > 0;
  }

  /*
   * A check saw an open period's finding again: it is seen until now, it
   * has not cleared, and at a worse level its worst finding is this one.
   */
  @CaptureSpan()
  public async markSeen(data: {
    id: string;
    finding: InstallationHealthFinding;
    level: InstallationHealthLevel;
    isWorse: boolean;
    checkedAt: Date;
  }): Promise<void> {
    await this.getRepository().manager.query(
      `UPDATE "InstanceHealthFindingPeriod"
        SET "lastSeenAt" = GREATEST("lastSeenAt", $2),
            "lastLevel" = $3,
            "level" = $4,
            "lastFinding" = $5::jsonb,
            "worstFinding" = CASE WHEN $6 THEN $5::jsonb ELSE "worstFinding" END,
            "checkCount" = "checkCount" + 1,
            "clearCheckCount" = 0,
            "clearedAt" = NULL,
            "updatedAt" = now(),
            "version" = "version" + 1
        WHERE "_id" = $1 AND "closedAt" IS NULL AND "deletedAt" IS NULL`,
      [
        data.id,
        data.checkedAt,
        data.finding.level,
        data.level,
        JSON.stringify(data.finding),
        data.isWorse,
      ],
    );
  }

  /*
   * A check did not see an open period's finding: one clear check more,
   * from the first that missed it, and closed at that first one once there
   * are enough.
   */
  @CaptureSpan()
  public async markNotSeen(data: {
    id: string;
    clearCheckCount: number;
    clearedAt: Date;
    isClosed: boolean;
  }): Promise<void> {
    await this.getRepository().manager.query(
      `UPDATE "InstanceHealthFindingPeriod"
        SET "clearCheckCount" = $2,
            "clearedAt" = $3,
            "closedAt" = CASE WHEN $4 THEN $3::timestamptz ELSE NULL END,
            "updatedAt" = now(),
            "version" = "version" + 1
        WHERE "_id" = $1 AND "closedAt" IS NULL AND "deletedAt" IS NULL`,
      [data.id, data.clearCheckCount, data.clearedAt, data.isClosed],
    );
  }

  /*
   * The periods that were open at some time from `from` on - every open
   * one, and those that closed since - newest first, at most `limit`.
   */
  @CaptureSpan()
  public async readPeriods(data: {
    from: Date;
    limit: number;
  }): Promise<Array<InstallationHealthHistoryPeriod>> {
    const rows: Array<PeriodRow> = await this.getRepository().manager.query(
      `SELECT "_id", "findingKey", "findingId", "level", "lastLevel",
          "openedAt", "lastSeenAt", "clearedAt", "closedAt", "checkCount",
          "clearCheckCount", "worstFinding", "lastFinding"
        FROM "InstanceHealthFindingPeriod"
        WHERE "deletedAt" IS NULL
          AND ("closedAt" IS NULL OR "closedAt" >= $1)
        ORDER BY "openedAt" DESC
        LIMIT $2`,
      [data.from, Math.max(1, Math.floor(data.limit))],
    );

    const periods: Array<InstallationHealthHistoryPeriod> = [];

    for (const row of rows || []) {
      const period: InstallationHealthHistoryPeriod | null =
        toHistoryPeriod(row);

      if (period) {
        periods.push(period);
      }
    }

    return periods;
  }

  /*
   * Drops the periods that closed more than the retention ago. An open
   * period stays, however long it has been open. Returns how many.
   */
  @CaptureSpan()
  public async pruneOldPeriods(): Promise<number> {
    const rows: Array<{ deletedCount: number | string }> =
      await this.getRepository().manager.query(
        `WITH "deleted" AS (
          DELETE FROM "InstanceHealthFindingPeriod"
          WHERE "closedAt" IS NOT NULL
            AND "closedAt" < now() - make_interval(days => $1)
          RETURNING "_id"
        )
        SELECT COUNT(*)::int AS "deletedCount" FROM "deleted"`,
        [INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS],
      );

    return Number(rows?.[0]?.deletedCount || 0);
  }
}

function toHistoryPeriod(
  row: PeriodRow,
): InstallationHealthHistoryPeriod | null {
  const openedAt: Date | null = toDate(row.openedAt);
  const lastSeenAt: Date | null = toDate(row.lastSeenAt);
  const lastFinding: InstallationHealthFinding | null = toFinding(
    row.lastFinding,
  );

  if (
    !openedAt ||
    !lastSeenAt ||
    !lastFinding ||
    typeof row.findingKey !== "string" ||
    !isInstallationHealthLevel(row.level)
  ) {
    return null;
  }

  return {
    findingKey: row.findingKey,
    // The kind as the server reads it now: a finding added since counts.
    kind: getInstallationHealthFindingKind(row.findingKey),
    level: row.level,
    lastLevel: isInstallationHealthLevel(row.lastLevel)
      ? row.lastLevel
      : row.level,
    openedAt: openedAt.toISOString(),
    lastSeenAt: lastSeenAt.toISOString(),
    clearedAt: toDate(row.clearedAt)?.toISOString() || null,
    closedAt: toDate(row.closedAt)?.toISOString() || null,
    checkCount: toCount(row.checkCount),
    finding: lastFinding,
    worstFinding: toFinding(row.worstFinding) || lastFinding,
  };
}

function toFinding(value: unknown): InstallationHealthFinding | null {
  const parsed: unknown = typeof value === "string" ? safeParse(value) : value;

  if (
    typeof parsed !== "object" ||
    parsed === null ||
    Array.isArray(parsed) ||
    typeof (parsed as { id?: unknown }).id !== "string"
  ) {
    return null;
  }

  return parsed as InstallationHealthFinding;
}

function safeParse(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return null;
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
