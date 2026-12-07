import Queue, { QueueName } from "../../Infrastructure/Queue";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * A BURST OF MONITORS CREATED OR DELETED MAKES ONE USAGE REPORT (#12372).
 *
 * Each monitor created, and each delete, reported the project's active
 * monitors to the payment provider there and then
 * (ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider): a count
 * under the active monitor limit's lock - the lock every monitor create
 * waits on - a live check of the project's payment setup (on the Free
 * plan, a read of its payment methods at the provider), a read of the
 * metered subscription and a usage record. A usage record holds the whole
 * count, so only the last of a burst matters, but a Terraform apply, an
 * import or an auto-import rule that made 1,000 monitors made 1,000 of
 * each: up to 3,000 payment provider calls, and 1,000 locked counts the
 * creates queued behind.
 *
 * Now a monitor create or delete queues the project's usage report on the
 * Worker queue, to run DELAY_MS later (ee Billing/Jobs/
 * ReportActiveMonitorUsage), so a burst gathers into one report, of the
 * count it ends at:
 *
 *   - while the project's job waits, a change adds nothing to it: the job
 *     counts the monitors when it runs (BullMQ deduplication by project);
 *   - a change made while the job runs is followed by the one job BullMQ
 *     keeps after it (keepLastIfActive): every change is followed by a
 *     report that starts after it;
 *   - one report at a time per project.
 *
 * Project.currentActiveMonitorsCount, which the report writes, lags the
 * monitors as long. The plan's limit does not: a create is held to it by a
 * count made with the INSERT (ActiveMonitorLimit.getCreateLimit).
 *
 * A job that fails is run again (JOB_ATTEMPTS), and the daily usage report
 * (ReportTelemetryMeteredPlan) reports every project it may bill monitors
 * for. Without Valkey, or when the job cannot be queued, the count is
 * reported where the monitors changed, as before.
 */

export const ACTIVE_MONITOR_USAGE_REPORT_JOB: string =
  "ActiveMonitoring:ReportUsage";

export default class ActiveMonitorUsageReportJob {
  /*
   * How long after the first change the project's report runs: the burst
   * it gathers, and how long the payment provider's count lags the
   * monitors.
   */
  public static DELAY_MS: number = 60_000;

  // BullMQ runs a report this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 10_000;

  // One usage report at a time per project.
  public static getDeduplicationId(projectId: ObjectID | string): string {
    return `active-monitor-usage-${projectId.toString()}`;
  }

  /*
   * Queues the project's usage report. False when the count is to be
   * reported now instead: the queue's Valkey is not connected, or the job
   * could not be queued. Never throws.
   *
   * The queue's Valkey is the queue Valkey when it is separate, the shared
   * one otherwise (JobDataRedis). A job added while it is down would wait
   * for it to come back, and the monitor's create or delete with it.
   */
  public static async queue(data: { projectId: ObjectID }): Promise<boolean> {
    if (!JobDataRedis.getConnectedClient()) {
      return false;
    }

    const projectId: string = data.projectId.toString();

    try {
      await Queue.addJob(
        QueueName.Worker,
        `active-monitor-usage-${projectId}-${ObjectID.generate().toString()}`,
        ACTIVE_MONITOR_USAGE_REPORT_JOB,
        { projectId: projectId },
        {
          // The id ends in a fresh UUID: no duplicate to look for.
          skipExistenceCheck: true,
          attempts: this.JOB_ATTEMPTS,
          backoffDelayInMs: this.JOB_BACKOFF_MS,
          removeWhenDone: true,
          deduplication: {
            id: this.getDeduplicationId(projectId),
            keepLastIfActive: true,
          },
          delayInMs: this.DELAY_MS,
        },
      );
    } catch (err) {
      logger.warn(
        `Could not queue the active monitor usage report of project ${projectId}; its count is reported now instead.`,
        { projectId: projectId } as LogAttributes,
      );
      logger.warn(err, { projectId: projectId } as LogAttributes);

      return false;
    }

    return true;
  }
}
