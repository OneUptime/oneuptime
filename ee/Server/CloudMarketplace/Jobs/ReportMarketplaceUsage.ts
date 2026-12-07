import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import CronRunReport from "App/FeatureSet/Workers/Utils/CronRunReport";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MarketplaceUsageReporter, {
  MarketplaceUsageRunResult,
} from "../MarketplaceUsageReporter";

/*
 * Reports the last hour of every marketplace-billed project - its plan's
 * seats, active monitors and telemetry - to the marketplace that bills it
 * (MarketplaceUsageReporter). A minute past every hour, so the hour it
 * reports has ended. Google Cloud asks for usage within an hour of it
 * happening; AWS and Microsoft take it for 24 hours. The minute is written
 * out: EVERY_HOUR leaves it to the workers, which could put it at any minute
 * of the hour, and Marketplace:VercelBilling bills the hour at a quarter past.
 *
 * A run starts no purchase once its time limit has passed, and the next run
 * starts with the purchases it did not reach (#12556): each of them is
 * billed then for all the time since its last report.
 *
 * A purchase whose report failed - Valkey not reached for its lock, the
 * database, its marketplace - fails the run once the others are reported,
 * saying how many (#13242): while Valkey is down, no run ends as one that
 * went fine.
 */
RunCron(
  "Marketplace:ReportUsage",
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : "1 * * * *",
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(50),
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    if (!IsBillingEnabled) {
      logger.debug(
        "Marketplace:ReportUsage Billing is not enabled. Skipping job.",
      );
      return;
    }

    const run: MarketplaceUsageRunResult =
      await MarketplaceUsageReporter.reportAll({
        jobName: "Marketplace:ReportUsage",
        deadline: deadline,
      });

    report.partial({
      failed: run.failed,
      done: run.started - run.failed,
      what: "purchases",
      error: run.firstError,
    });
  },
);
