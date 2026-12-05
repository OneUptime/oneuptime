import os from "os";
import { DataSource } from "typeorm";
import { AppVersion } from "../../EnvironmentConfig";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import ClickhouseSchemaSyncUtil, {
  CLICKHOUSE_SCHEMA_ISSUES_KEPT,
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../Types/Database/ClickhouseSchemaSync";
import { scrubMigrationErrorText } from "./MigrationFailureLog";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC FOUND, KEPT IN POSTGRESQL (#12891).
 *
 * The sync (AnalyticsTableManagement.createTables and
 * createMaterializedViews) only adds. What it cannot do - change a column's
 * type, create a view on a table whose aggregate columns are of an older
 * type - it logged, mostly as warnings LOG_LEVEL=ERROR hides, and a view it
 * left out kept the telemetry it fills from filling, unseen. A sync now
 * notes each of these in a ClickhouseSchemaSyncReport as it goes, and
 * writes one row when it is through, or stops: the latest row is what the
 * Migrations page lists and OneUptime Health warns of.
 *
 * Every write is best-effort: it never fails or holds up the sync, and
 * before ClickhouseSchemaSync exists (its migration is among those of the
 * release that has it) nothing is written.
 */

// The longest error kept: of a sync that failed, or of one thing it could not do.
const MAX_ERROR_MESSAGE_LENGTH: number = 10000;
const MAX_REASON_LENGTH: number = 2000;
const MAX_SHORT_TEXT_LENGTH: number = 100;

// Syncs older than this are deleted when a process writes its first.
const SYNCS_KEPT_FOR_DAYS: number = 30;

const INSERT_SYNC: string = `INSERT INTO "ClickhouseSchemaSync"
  ("_id", "appVersion", "hostName", "status", "errorMessage", "issues", "syncedAt", "version", "createdAt", "updatedAt")
VALUES ($1, $2, $3, $4, $5, $6::jsonb, now(), 1, now(), now())`;

const PRUNE_SYNCS: string = `DELETE FROM "ClickhouseSchemaSync" WHERE "syncedAt" < now() - interval '${SYNCS_KEPT_FOR_DAYS} days'`;

const FIND_TABLE: string = `SELECT to_regclass('"ClickhouseSchemaSync"') IS NOT NULL AS "exists"`;

// The latest sync, which stands for the schema as it is: one indexed read.
export const LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY: string = `SELECT "appVersion", "hostName", "status", "errorMessage", "issues", "syncedAt"
  FROM "ClickhouseSchemaSync"
 ORDER BY "syncedAt" DESC
 LIMIT 1`;

// An error as the row keeps it: credentials redacted, and never throwing.
const describeError: (error: unknown, maxLength: number) => string | null = (
  error: unknown,
  maxLength: number,
): string | null => {
  try {
    return scrubMigrationErrorText(
      error instanceof Error
        ? error.message || error.name || "Unknown error"
        : String(error),
    ).substring(0, maxLength);
  } catch {
    return null;
  }
};

// One thing the sync could not do, as it notes it.
export interface ClickhouseSchemaIssueNote {
  kind: ClickhouseSchemaIssueKind;
  table: string;
  column?: string | undefined;
  view?: string | undefined;
  telemetry?: string | undefined;
  expectedType?: string | undefined;
  actualType?: string | undefined;
  isAggregate?: boolean | undefined;
  error?: unknown;
}

/*
 * What one sync could not do, noted as it goes: the first
 * CLICKHOUSE_SCHEMA_ISSUES_KEPT, in the order found, and how many in all.
 */
export class ClickhouseSchemaSyncReport {
  private readonly found: Array<ClickhouseSchemaIssue> = [];
  private count: number = 0;

  public note(issue: ClickhouseSchemaIssueNote): void {
    this.count++;

    if (this.found.length >= CLICKHOUSE_SCHEMA_ISSUES_KEPT) {
      return;
    }

    this.found.push({
      kind: issue.kind,
      table: issue.table,
      column: issue.column || null,
      view: issue.view || null,
      telemetry: issue.telemetry || null,
      expectedType: issue.expectedType || null,
      actualType: issue.actualType || null,
      isAggregate: issue.isAggregate === true,
      reason:
        issue.error === undefined
          ? null
          : describeError(issue.error, MAX_REASON_LENGTH),
    });
  }

  public getIssues(): Array<ClickhouseSchemaIssue> {
    return [...this.found];
  }

  // How many it found, the ones not kept too.
  public getIssueCount(): number {
    return this.count;
  }
}

export default class ClickhouseSchemaSyncLog {
  private static hasPruned: boolean = false;
  private static hasWarned: boolean = false;

  /*
   * Writes how a sync ended, with what it could not do: Done, or Failed
   * with the error that stopped it. Returns whether it was written; never
   * throws.
   */
  public static async record(
    dataSource: DataSource | null | undefined,
    data: { report: ClickhouseSchemaSyncReport; error?: unknown },
  ): Promise<boolean> {
    if (!dataSource || !dataSource.isInitialized) {
      return false;
    }

    try {
      const rows: unknown = await dataSource.query(FIND_TABLE);

      if (
        !Array.isArray(rows) ||
        !(rows[0] as { exists?: unknown } | undefined)?.exists
      ) {
        return false;
      }

      const hasFailed: boolean = data.error !== undefined;

      await dataSource.query(INSERT_SYNC, [
        ObjectID.generate().toString(),
        AppVersion.substring(0, MAX_SHORT_TEXT_LENGTH) || "unknown",
        os.hostname().substring(0, MAX_SHORT_TEXT_LENGTH),
        hasFailed
          ? ClickhouseSchemaSyncStatus.Failed
          : ClickhouseSchemaSyncStatus.Done,
        hasFailed ? describeError(data.error, MAX_ERROR_MESSAGE_LENGTH) : null,
        JSON.stringify(data.report.getIssues()),
      ]);

      if (!ClickhouseSchemaSyncLog.hasPruned) {
        ClickhouseSchemaSyncLog.hasPruned = true;
        await dataSource.query(PRUNE_SYNCS);
      }

      return true;
    } catch (error) {
      // Said once: the sync goes on whether it is written or not.
      if (!ClickhouseSchemaSyncLog.hasWarned) {
        ClickhouseSchemaSyncLog.hasWarned = true;
        logger.warn(
          `Could not write what the ClickHouse schema sync found to ClickhouseSchemaSync, so the Migrations page cannot list it: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }

      return false;
    }
  }

  // The latest sync, or null: none yet, no table yet, or a read that failed.
  public static async readLatest(
    dataSource: DataSource | null | undefined,
  ): Promise<ClickhouseSchemaSyncSnapshot | null> {
    if (!dataSource || !dataSource.isInitialized) {
      return null;
    }

    try {
      const rows: unknown = await dataSource.query(
        LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY,
      );

      return Array.isArray(rows)
        ? ClickhouseSchemaSyncUtil.read(rows[0])
        : null;
    } catch {
      return null;
    }
  }
}
