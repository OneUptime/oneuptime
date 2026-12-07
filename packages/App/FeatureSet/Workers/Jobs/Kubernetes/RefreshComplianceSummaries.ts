import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import OneUptimeDate from "Common/Types/Date";
import KubernetesClusterComplianceSummary, {
  ComplianceSummaryRefreshResult,
} from "Common/Server/Utils/Kubernetes/KubernetesClusterComplianceSummary";

/*
 * ------------------------------------------------------------------
 * Kubernetes:RefreshComplianceSummaries (#9876)
 *
 * Runs every 5 minutes, the agent's default resourceSpecs interval: each
 * cluster that is due is scored against its hardening frameworks again and
 * its summary kept on its record, for Kubernetes' Compliance page, which
 * compares every cluster without scoring any. Due (#12345,
 * KubernetesCluster.complianceSummaryDueAt) is a cluster never scored; one
 * whose inventory changed, 15 minutes after its last scoring at the
 * soonest; one whose compliance settings changed, however they were
 * changed; one with an accepted finding that expired; and any scored about
 * six hours ago, nothing having changed (KubernetesClusterComplianceSummary).
 * The one due longest first, read from an index, at most 100 a run, until
 * the run's deadline; a cluster that fails is tried again next run.
 * ------------------------------------------------------------------
 */

RunCron(
  "Kubernetes:RefreshComplianceSummaries",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    try {
      const result: ComplianceSummaryRefreshResult =
        await KubernetesClusterComplianceSummary.refreshDueClusters({
          now: OneUptimeDate.getCurrentDate(),
          deadline,
        });

      if (result.refreshed > 0 || result.failed > 0 || result.left > 0) {
        logger.debug(
          `RefreshComplianceSummaries: scored ${result.refreshed} cluster(s), ${result.failed} failed, ${result.left} left for the next run`,
        );
      }

      /*
       * A cluster that failed is tried again next run, and the run ends as
       * failed (#13052); one left for the next run is not a failure.
       */
      report.partial({
        failed: result.failed,
        done: result.refreshed,
        what: "Kubernetes clusters",
      });
    } catch (err) {
      logger.error(
        `RefreshComplianceSummaries cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
