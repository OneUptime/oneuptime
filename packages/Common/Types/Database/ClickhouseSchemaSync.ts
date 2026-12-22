/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC FOUND, AS EVERY BUILD READS IT (#12891).
 *
 * The sync (AnalyticsTableManagement.createTables and
 * createMaterializedViews), run by the migrate Job or by OneUptime as it
 * starts, can only add: a table, a column, a view. What it could not do it
 * only logged, mostly at a level LOG_LEVEL=ERROR hides: a column whose type
 * differs from the model, a materialized view it left out, one it could not
 * create. Each sync now keeps what it found in one row of
 * ClickhouseSchemaSync (Server/Utils/Database/ClickhouseSchemaSyncLog), the
 * latest one standing for the schema as it is, for the Migrations page and
 * OneUptime Health to say.
 *
 * The values are stored as written here: an older build reads them with one
 * plain query, so a value is never renamed.
 */

export enum ClickhouseSchemaIssueKind {
  // A column whose type differs from the model's: the sync never changes one.
  ColumnType = "ColumnType",
  // A column the model has that the sync could not add.
  ColumnNotAdded = "ColumnNotAdded",
  // A missing materialized view the sync left out: what it fills stops filling.
  ViewLeftOut = "ViewLeftOut",
  // A materialized view that differs from the model, which the sync left as it is.
  ViewLeftAsItIs = "ViewLeftAsItIs",
  // A materialized view the sync could not create, or recreate.
  ViewFailed = "ViewFailed",
}

export enum ClickhouseSchemaSyncStatus {
  // Through every table and view; what it could not do is in its issues.
  Done = "Done",
  // Stopped by an error: its issues are those found until then.
  Failed = "Failed",
}

export interface ClickhouseSchemaIssue {
  kind: ClickhouseSchemaIssueKind;
  // The table: a column's, or the one a view fills.
  table: string;
  column: string | null;
  view: string | null;
  /*
   * The telemetry the table holds, as its model names it ("Metric 1-Minute
   * Aggregates"): what stops filling when its view is missing.
   */
  telemetry: string | null;
  // A column's type: the model's and the table's.
  expectedType: string | null;
  actualType: string | null;
  /*
   * An AggregateFunction column: while its type differs, no view that fills
   * its table can be created.
   */
  isAggregate: boolean;
  // Why the sync could not do it: an error, or what it found.
  reason: string | null;
}

export interface ClickhouseSchemaSyncSnapshot {
  // The release whose models the sync compared the schema with.
  appVersion: string;
  hostName: string | null;
  status: ClickhouseSchemaSyncStatus;
  // Why a sync that failed stopped.
  errorMessage: string | null;
  issues: Array<ClickhouseSchemaIssue>;
  // When it finished (ISO), by the database's clock.
  syncedAt: string;
}

// The most issues a sync keeps: the first ones, in the order it found them.
export const CLICKHOUSE_SCHEMA_ISSUES_KEPT: number = 100;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const timeOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const ms: number =
    value instanceof Date
      ? value.getTime()
      : typeof value === "string"
        ? Date.parse(value)
        : Number.NaN;

  return Number.isNaN(ms) ? null : new Date(ms).toISOString();
};

const textOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value.trim() : null;
};

const oneOf: <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
) => T | null = <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
): T | null => {
  return typeof value === "string" && values.includes(value as T)
    ? (value as T)
    : null;
};

export default class ClickhouseSchemaSyncUtil {
  /*
   * An issue as a row's list, or an answer, has it: one without its kind or
   * table is none.
   */
  public static readIssue(value: unknown): ClickhouseSchemaIssue | null {
    if (!isObject(value)) {
      return null;
    }

    const kind: ClickhouseSchemaIssueKind | null = oneOf(
      value["kind"],
      Object.values(ClickhouseSchemaIssueKind),
    );
    const table: string | null = textOf(value["table"]);

    if (!kind || !table) {
      return null;
    }

    return {
      kind: kind,
      table: table,
      column: textOf(value["column"]),
      view: textOf(value["view"]),
      telemetry: textOf(value["telemetry"]),
      expectedType: textOf(value["expectedType"]),
      actualType: textOf(value["actualType"]),
      isAggregate: value["isAggregate"] === true,
      reason: textOf(value["reason"]),
    };
  }

  /*
   * A sync as its row, or an answer, has it, read strictly: one without its
   * release, status or time is none. Its issues that do not read are left
   * out.
   */
  public static read(value: unknown): ClickhouseSchemaSyncSnapshot | null {
    if (!isObject(value)) {
      return null;
    }

    const appVersion: string | null = textOf(value["appVersion"]);
    const status: ClickhouseSchemaSyncStatus | null = oneOf(
      value["status"],
      Object.values(ClickhouseSchemaSyncStatus),
    );
    const syncedAt: string | null = timeOf(value["syncedAt"]);

    if (!appVersion || !status || !syncedAt) {
      return null;
    }

    const issues: Array<ClickhouseSchemaIssue> = [];

    for (const issue of Array.isArray(value["issues"]) ? value["issues"] : []) {
      const read: ClickhouseSchemaIssue | null =
        ClickhouseSchemaSyncUtil.readIssue(issue);

      if (read) {
        issues.push(read);
      }
    }

    return {
      appVersion: appVersion,
      hostName: textOf(value["hostName"]),
      status: status,
      errorMessage: textOf(value["errorMessage"]),
      issues: issues,
      syncedAt: syncedAt,
    };
  }
}
