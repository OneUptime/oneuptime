import RunCron from "../../Utils/Cron";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import AgedStoredChecks, {
  AgedStoredChecksSummary,
  TRIM_TIME_BUDGET_MS,
} from "Common/Server/Utils/Retention/AgedStoredChecks";
import { formatStoredBytes } from "Common/Server/Utils/Retention/StoredLogScreenshots";
import logger from "Common/Server/Utils/Logger";

/*
 * Trims the check an incident, an alert or a monitor status change keeps
 * to its summary once it has been kept in full long enough (issue #12203):
 * 90 days on OneUptime Cloud, the master admin's pick on a self-hosted
 * server (Admin Dashboard > Settings > Data Retention), never when it is
 * Forever. The evaluation summary and the small fields stay; the response
 * body and the other large fields go. See AgedStoredChecks for what is
 * kept, how, and the bounds.
 *
 * Hourly, a bounded amount of work a run: a server's years of checks are
 * trimmed over its first days, and from then on a run reads the hour's
 * rows that aged past the length. The timeout leaves the last trim room to
 * finish after the run's own budget is spent; the run stops at its deadline
 * too - its time limit, or its lock lost.
 */
export const logAgedStoredChecksSummary: (
  summary: AgedStoredChecksSummary,
) => void = (summary: AgedStoredChecksSummary): void => {
  const rowsWritten: number =
    summary.rowsTrimmed + summary.rowsReplacedByMarkers;

  if (
    rowsWritten === 0 &&
    summary.failedRows === 0 &&
    summary.failedTables === 0
  ) {
    return;
  }

  const parts: Array<string> = [
    `trimmed ${rowsWritten} stored ${rowsWritten === 1 ? "check" : "checks"} older than ${summary.keptInFullForDays} days to their summary (${formatStoredBytes(summary.storedBytesBefore)} as stored before, ${formatStoredBytes(summary.storedBytesAfter)} after)`,
  ];

  if (summary.rowsReplacedByMarkers > 0) {
    parts.push(
      `${summary.rowsReplacedByMarkers} of them could not be trimmed within the database's limits and ${summary.rowsReplacedByMarkers === 1 ? "keeps" : "keep"} only a note that ${summary.rowsReplacedByMarkers === 1 ? "it was" : "they were"} trimmed`,
    );
  }

  if (summary.failedRows > 0) {
    parts.push(
      `${summary.failedRows} ${summary.failedRows === 1 ? "row" : "rows"} failed and ${summary.failedRows === 1 ? "is" : "are"} tried again next run`,
    );
  }

  if (summary.failedTables > 0) {
    parts.push(
      `${summary.failedTables} ${summary.failedTables === 1 ? "table" : "tables"} failed and ${summary.failedTables === 1 ? "is" : "are"} tried again next run`,
    );
  }

  if (summary.isCutShort) {
    parts.push("the rest wait for the next run");
  }

  logger.info(`Aged stored checks: ${parts.join("; ")}.`);
};

RunCron(
  "Monitor:TrimAgedStoredChecks",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: TRIM_TIME_BUDGET_MS + 2 * 60 * 1000,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      logAgedStoredChecksSummary(
        await AgedStoredChecks.run({ deadline: deadline }),
      );
    } catch (error) {
      logger.error(
        "Aged stored checks: trimming the checks kept past their length failed. It is tried again next run.",
      );
      logger.error(error);
    }
  },
);
