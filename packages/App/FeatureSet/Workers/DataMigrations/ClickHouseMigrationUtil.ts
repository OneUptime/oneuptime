import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";

export interface ClickHouseJsonResult {
  data?: Array<Record<string, unknown>>;
}

/*
 * What getProjectionNamesOfDefinition reads a table's definition as: a
 * quoted string ('...'), a quoted name ("..." or `...`), or a projection
 * and its name (captured), bare or backquoted.
 */
const DEFINITION_TOKENS: RegExp =
  /'(?:[^'\\]|\\.|'')*'|"(?:[^"\\]|\\.|"")*"|`(?:[^`\\]|\\.|``)*`|\bPROJECTION\s+(`(?:[^`\\]|\\.|``)*`|[A-Za-z_][A-Za-z0-9_]*)\s*\(/g;

/**
 * Shared read-only helpers for hand-written ClickHouse DataMigrations:
 * existence/column/DDL introspection used by guards so legacy migrations
 * no-op cleanly on installs where their target tables never existed
 * (e.g. V2 telemetry tables on a fresh V3 install).
 *
 * NOTE: this module previously also contained the chunked V2 -> V3
 * historical copy engine. That copy was removed by decision (2026-06-11):
 * the V3 cut is forward-only — V3 tables start fresh and history ages in
 * over the retention window. Operators who want to carry history forward
 * run the documented queries by hand via clickhouse-client instead; see
 * App/FeatureSet/Docs/Content/en/installation/upgrading.md ('Upgrading from OneUptime 10 → 11').
 */
export default class ClickHouseMigrationUtil {
  public static async tableExists(table: string): Promise<boolean> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(`EXISTS TABLE ${table}`);
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    const row: Record<string, unknown> | undefined = json.data?.[0];
    return row ? Number(Object.values(row)[0]) === 1 : false;
  }

  public static async getColumns(table: string): Promise<Array<string>> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT name FROM system.columns WHERE database = currentDatabase() AND table = '${table}' ORDER BY position`,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    return (json.data ?? []).map((r: Record<string, unknown>) => {
      return String(r["name"]);
    });
  }

  /**
   * Names of the projections `table` has, sorted; none if it has none or
   * does not exist. Read through the migration connection, from the server
   * the migration's DDL goes to, never a read replica that may lag it.
   *
   * From system.projections where the server has it. ClickHouse 24.8 has
   * not, and a migration that asked it would fail there at every run and
   * hold back every migration after it: there the names are read from the
   * table's definition instead.
   */
  public static async getProjectionNames(
    table: string,
  ): Promise<Array<string>> {
    const escapedTable: string = table.replace(/'/g, "''");

    if (!(await ClickHouseMigrationUtil.serverListsProjections())) {
      const definitions: { json: () => Promise<unknown> } =
        await MetricService.executeQuery(
          `SELECT create_table_query FROM system.tables WHERE database = currentDatabase() AND name = '${escapedTable}'`,
          MigrationExecuteOptions,
        );
      const definition: unknown = (
        (await definitions.json()) as ClickHouseJsonResult
      ).data?.[0]?.["create_table_query"];

      return definition === undefined
        ? []
        : ClickHouseMigrationUtil.getProjectionNamesOfDefinition(
            String(definition),
          );
    }

    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT name FROM system.projections WHERE database = currentDatabase() AND table = '${escapedTable}' ORDER BY name`,
        MigrationExecuteOptions,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    return (json.data ?? []).map((r: Record<string, unknown>) => {
      return String(r["name"]);
    });
  }

  // Whether the server has system.projections: ClickHouse 24.8 has not.
  public static async serverListsProjections(): Promise<boolean> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        "SELECT count() AS found FROM system.tables WHERE database = 'system' AND name = 'projections'",
        MigrationExecuteOptions,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;

    return Number(json.data?.[0]?.["found"] ?? 0) > 0;
  }

  /**
   * The projections a table's definition, as system.tables holds it,
   * declares, sorted: each `PROJECTION <name> (` outside a quoted string or
   * name, since a column's COMMENT may say anything. ClickHouse 24.8 and
   * 26.7 write the name bare, or backquoted where it needs to be.
   */
  public static getProjectionNamesOfDefinition(
    definition: string,
  ): Array<string> {
    const names: Array<string> = [];

    for (const token of definition.matchAll(DEFINITION_TOKENS)) {
      const name: string | undefined = token[1];

      // A quoted string or name, read whole so nothing in it is matched.
      if (name === undefined) {
        continue;
      }

      names.push(
        name.startsWith("`")
          ? name
              .slice(1, -1)
              .replace(
                /\\(.)|``/g,
                (_quoted: string, escaped: string | undefined): string => {
                  return escaped ?? "`";
                },
              )
          : name,
      );
    }

    return names.sort();
  }

  /**
   * Names of the materialized views whose SELECT reads from `table`.
   * This is the exact set ClickHouse consults when it rejects
   * ALTER DROP/RENAME COLUMN with error 524 ALTER_OF_COLUMN_IS_FORBIDDEN
   * (system.tables.dependencies_table on the source table), so a
   * migration that must alter an MV-referenced column can drop these
   * view triggers first and recreate them from the models afterwards
   * via AnalyticsTableManagement.createMaterializedViews().
   */
  public static async getDependentMaterializedViews(
    table: string,
  ): Promise<Array<string>> {
    const escapedTable: string = table.replace(/'/g, "''");
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT name FROM system.tables WHERE database = currentDatabase() AND engine = 'MaterializedView' AND name IN (SELECT arrayJoin(dependencies_table) FROM system.tables WHERE database = currentDatabase() AND name = '${escapedTable}')`,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    return (json.data ?? []).map((r: Record<string, unknown>) => {
      return String(r["name"]);
    });
  }

  /**
   * Whether `column` is part of `table`'s ORDER BY (sorting key). False if
   * the column or the table does not exist. Distinguishes a column that was
   * merely ADDed (e.g. by the boot-time reconcileColumns self-heal, which
   * cannot touch ORDER BY) from one that is genuinely in the sort key, so a
   * migration can rebuild a table whose key is wrong even though the column
   * is already present.
   */
  public static async isColumnInSortingKey(
    table: string,
    column: string,
  ): Promise<boolean> {
    const escapedTable: string = table.replace(/'/g, "''");
    const escapedColumn: string = column.replace(/'/g, "''");
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT is_in_sorting_key FROM system.columns WHERE database = currentDatabase() AND table = '${escapedTable}' AND name = '${escapedColumn}' LIMIT 1`,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    const row: Record<string, unknown> | undefined = json.data?.[0];
    return row ? Number(row["is_in_sorting_key"]) === 1 : false;
  }

  /**
   * How a column's value is filled when a row does not carry it: its
   * system.columns default_kind ('' for none, else DEFAULT / MATERIALIZED /
   * ALIAS / EPHEMERAL) and default_expression, as ClickHouse formats it. Null
   * when the table has no such column.
   */
  public static async getColumnDefault(
    table: string,
    column: string,
  ): Promise<{ kind: string; expression: string } | null> {
    const escapedTable: string = table.replace(/'/g, "''");
    const escapedColumn: string = column.replace(/'/g, "''");
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT default_kind, default_expression FROM system.columns WHERE database = currentDatabase() AND table = '${escapedTable}' AND name = '${escapedColumn}' LIMIT 1`,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    const row: Record<string, unknown> | undefined = json.data?.[0];

    if (!row) {
      return null;
    }

    return {
      kind: String(row["default_kind"] ?? ""),
      expression: String(row["default_expression"] ?? ""),
    };
  }

  /** Stored CREATE statement of a table/view, or null if it does not exist. */
  public static async getCreateQuery(name: string): Promise<string | null> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        `SELECT create_table_query FROM system.tables WHERE database = currentDatabase() AND name = '${name}' LIMIT 1`,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;
    const row: Record<string, unknown> | undefined = json.data?.[0];
    const createQuery: unknown = row?.["create_table_query"];
    return typeof createQuery === "string" ? createQuery : null;
  }
}
