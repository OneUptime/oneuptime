import RunCron from "../../Utils/Cron";
import { EVERY_DAY } from "Common/Utils/CronTime";
import TelemetryUsageBillingService from "Common/Server/Services/TelemetryUsageBillingService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";

/*
 * Retention for the daily telemetry usage rows (TelemetryUsageBilling): the
 * days past the instance's telemetry usage retention (Admin Dashboard >
 * Settings > Data Retention, 120 days unless changed) are deleted, with
 * billing on or off. Never inside metering's one-week catch-up, whatever is
 * saved: TelemetryUsageBillingService.deleteUsageOlderThanRetention.
 *
 * A batch at a time, none started once the run's time limit has passed:
 * a large backlog is deleted over a few days (#12154).
 */
export const DELETE_OLD_TELEMETRY_USAGE_JOB_NAME: string =
  "TelemetryUsage:DeleteOldTelemetryUsage";

/*
 * Half an hour of the day between runs. It was the 5-minute default, which
 * only marked a longer run failed while its deletes went on (#12154).
 */
export const DELETE_OLD_TELEMETRY_USAGE_TIME_LIMIT_MS: number = 30 * 60 * 1000;

RunCron(
  DELETE_OLD_TELEMETRY_USAGE_JOB_NAME,
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: DELETE_OLD_TELEMETRY_USAGE_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    const result: { deleted: number; cutoff: Date; retentionInDays: number } =
      await TelemetryUsageBillingService.deleteUsageOlderThanRetention(
        deadline,
      );

    logger.debug(
      `${DELETE_OLD_TELEMETRY_USAGE_JOB_NAME}: deleted ${result.deleted} usage row(s) of the days before ${result.cutoff.toISOString()} (kept ${result.retentionInDays} days)${deadline.hasPassed() ? "; its deadline passed, and its next run deletes the rest" : ""}.`,
    );
  },
);
