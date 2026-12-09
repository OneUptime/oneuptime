import AnalyticsTableManagement from "./TableManegement";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import ClickhouseSchemaSyncLog, {
  ClickhouseSchemaSyncReport,
} from "Common/Server/Utils/Database/ClickhouseSchemaSyncLog";
import logger from "Common/Server/Utils/Logger";

/*
 * THE CLICKHOUSE SCHEMA SYNC, AND WHAT IT FOUND (#12891).
 *
 * The migrate Job (Migrate.ts), and OneUptime as it starts where no Job
 * owns it (Workers/Index.ts, RUN_DATABASE_MIGRATIONS_ON_BOOT), sync
 * ClickHouse's tables and materialized views with the models. What the sync
 * could not do - a column whose type differs from the model, a view it left
 * out or could not create - is noted as it goes and written to
 * ClickhouseSchemaSync when it is through, or when an error stops it, for
 * the Migrations page and OneUptime Health. The sync itself is as it was:
 * what it could not do is not fatal, and an error that stops it is thrown
 * on, as before.
 */
export default class ClickhouseSchemaSync {
  public static async run(): Promise<void> {
    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    try {
      await AnalyticsTableManagement.createTables(undefined, report);
      await AnalyticsTableManagement.createMaterializedViews(undefined, report);
    } catch (error) {
      await ClickhouseSchemaSyncLog.record(
        PostgresAppInstance.getDataSource(),
        {
          report: report,
          error: error,
        },
      );
      throw error;
    }

    if (report.getIssueCount() > 0) {
      logger.warn(
        `The ClickHouse schema sync could not do ${report.getIssueCount()} thing(s), listed on the Admin Dashboard's Migrations page.`,
      );
    }

    await ClickhouseSchemaSyncLog.record(PostgresAppInstance.getDataSource(), {
      report: report,
    });
  }
}
