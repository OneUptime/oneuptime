import RunCron from "../../Utils/Cron";
import { EVERY_DAY, EVERY_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import Services from "Common/Server/Services/Index";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OlderRowsPurge, {
  OLDER_ROWS_PURGE_TIME_BUDGET_MS,
  OlderRowsPurgeLogRetention,
  OlderRowsPurgeSummary,
} from "Common/Server/Utils/Retention/OlderRowsPurge";
import ServerLogRetention from "Common/Server/Utils/Retention/ServerLogRetention";
import SoftDeletedRowsPurge, {
  SOFT_DELETED_ROWS_PURGE_TIME_BUDGET_MS,
  SOFT_DELETED_ROWS_RETENTION_IN_DAYS,
  SoftDeletedRowsPurgeSummary,
} from "Common/Server/Utils/Retention/SoftDeletedRowsPurge";
import { TablePurgedTable } from "Common/Server/Utils/Retention/TablePurgeWalk";

/*
 * How long this server keeps its notification and run logs (#12202) and
 * OneUptime AI's history (#12205), as its master admin set it, where
 * billing is off: OneUptime Cloud's tables keep their own windows. How long
 * it keeps its monitors' status history (#12211), on every installation,
 * OneUptime Cloud included (ServerLogRetention.forPurge). A read that fails
 * leaves the run to the services' own windows - no row is deleted by a
 * length that could not be read - and the next run reads it again.
 */
async function readServerLogRetention(): Promise<
  OlderRowsPurgeLogRetention | undefined
> {
  try {
    return ServerLogRetention.forPurge(
      await ServerLogRetention.read(),
      IsBillingEnabled,
    );
  } catch (error) {
    logger.error(
      "Retention: reading how long this server keeps its notification and run logs, AI history and monitor status history failed. They are kept this run.",
    );
    logger.error(error);
    return undefined;
  }
}

// The tables a run deleted rows from, and how many, for its log line.
function listPurgedTables(tables: Array<TablePurgedTable>): string {
  return tables
    .map((table: TablePurgedTable): string => {
      return `${table.table}: ${table.purged}`;
    })
    .join(", ");
}

/*
 * Deletes for good the rows soft deleted more than 30 days ago: on every
 * installation those OneUptime soft deletes on its own - the discovered
 * devices the hourly age-out removes - and where billing is on (OneUptime
 * Cloud) every table's. See SoftDeletedRowsPurge for which rows, how, and
 * why (issue #6528).
 *
 * Daily, a bounded amount of work a run: a backlog of millions drains over a
 * few days. The timeout leaves the batch in flight, and one batch of each
 * table left, room to finish after the run's own budget is spent.
 */
RunCron(
  "HardDelete:HardDeleteItemsInDatabase",
  {
    schedule: IsDevelopment ? EVERY_MINUTE : EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: SOFT_DELETED_ROWS_PURGE_TIME_BUDGET_MS + 10 * 60 * 1000,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const summary: SoftDeletedRowsPurgeSummary =
        await SoftDeletedRowsPurge.run({
          services: Services,
          isBillingEnabled: IsBillingEnabled,
          deadline: deadline,
        });

      if (
        summary.purged > 0 ||
        summary.failedTables > 0 ||
        summary.isCutShort
      ) {
        const tables: string = listPurgedTables(summary.purgedTables);

        logger.info(
          `Soft-deleted rows: deleted ${summary.purged} rows for good that were deleted more than ${SOFT_DELETED_ROWS_RETENTION_IN_DAYS} days ago${tables ? ` (${tables})` : ""}${summary.failedTables > 0 ? `; ${summary.failedTables} tables failed and are tried again next run` : ""}${summary.isCutShort ? "; the rest wait for the next run" : ""}.`,
        );
      }
    } catch (error) {
      logger.error(
        `Soft-deleted rows: deleting the rows deleted more than ${SOFT_DELETED_ROWS_RETENTION_IN_DAYS} days ago failed.`,
      );
      logger.error(error);
    }
  },
);

/*
 * Deletes for good the rows older than their table keeps them: each
 * service names the column and the number of days
 * (DatabaseService.hardDeleteItemsOlderThanInDays), most only where billing
 * is on, some on every install; where billing is off, the notification and
 * run logs (#12202) and OneUptime AI's history (#12205) as long as the
 * server's master admin set; and on every install, the monitors' status
 * history once the master admin picks a length for it (#12211). See
 * OlderRowsPurge for which rows, how, and why (issue #8894).
 *
 * Daily, a bounded amount of work a run: 1,000 rows a statement, within a
 * time budget, then one batch for each table left. The timeout leaves the
 * batch in flight, and those batches, room to finish after the run's own
 * budget is spent.
 */
RunCron(
  "HardDelete:HardDeleteOlderItemsInDatabase",
  {
    schedule: IsDevelopment ? EVERY_MINUTE : EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: OLDER_ROWS_PURGE_TIME_BUDGET_MS + 10 * 60 * 1000,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
        services: Services,
        deadline: deadline,
        logRetention: await readServerLogRetention(),
      });

      if (
        summary.purged > 0 ||
        summary.failedTables > 0 ||
        summary.isCutShort
      ) {
        const tables: string = listPurgedTables(summary.purgedTables);

        logger.info(
          `Retention: deleted ${summary.purged} rows for good that were older than their table keeps them${tables ? ` (${tables})` : ""}${summary.failedTables > 0 ? `; ${summary.failedTables} tables failed and are tried again next run` : ""}${summary.isCutShort ? "; the rest wait for the next run" : ""}.`,
        );
      }
    } catch (error) {
      logger.error(
        "Retention: deleting the rows older than their table keeps them failed.",
      );
      logger.error(error);
    }
  },
);
