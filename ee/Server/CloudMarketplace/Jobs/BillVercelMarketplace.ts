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
import MarketplaceConfig from "../MarketplaceConfig";
import VercelMarketplaceBilling, {
  VercelBillingRunResult,
} from "../Vercel/VercelMarketplaceBilling";

/*
 * Bills every Vercel team for its OneUptime resources
 * (VercelMarketplaceBilling): the running totals of the month every hour,
 * the invoice of each month once it has ended, and the final invoice of a
 * team that uninstalled OneUptime - after its projects are deleted. A
 * quarter past every hour, so the hourly usage report (a minute past) has
 * written the hour it bills.
 *
 * An installation whose billing failed - Valkey not reached for its lock,
 * the database, Vercel - fails the run once the others are billed, saying
 * how many (#13242): while Valkey is down, no run ends as one that went
 * fine.
 */
RunCron(
  "Marketplace:VercelBilling",
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : "15 * * * *",
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(40),
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    if (!IsBillingEnabled || !MarketplaceConfig.isVercelConfigured()) {
      logger.debug(
        "Marketplace:VercelBilling Vercel Marketplace is not set up. Skipping job.",
      );
      return;
    }

    // Starts no installation past its time limit; the next run carries on (#12556).
    const run: VercelBillingRunResult = await VercelMarketplaceBilling.runAll({
      jobName: "Marketplace:VercelBilling",
      deadline: deadline,
    });

    report.partial({
      failed: run.failed,
      done: run.started - run.failed,
      what: "Vercel installations",
      error: run.firstError,
    });
  },
);
