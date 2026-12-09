import { EVERY_DAY } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorService from "Common/Server/Services/MonitorService";
import MonitorStatusTimelineReconciler, {
  RepairStaleOpenRowsResult,
  RestoreMissingStatusTimelinesResult,
} from "Common/Server/Utils/Monitor/MonitorStatusTimelineReconciler";
import ObjectID from "Common/Types/ObjectID";

// How many restored monitors the log names by id; the rest are counted.
const MONITORS_NAMED_IN_LOG: number = 100;

/*
 * Repairs MonitorStatusTimeline rows that were left open (endsAt IS NULL) even though a later
 * row exists on the same monitor. These are produced by a race on the write path: two probe
 * results for the same monitor resolve the same predecessor and both INSERT a status row
 * milliseconds apart, and only the later one is ever closed.
 *
 * An orphaned open row poisons everything downstream of it:
 *   - status page uptime queries pull open rows in with no lower date bound, so a months-old
 *     orphan lands inside a 30 day report window,
 *   - uptime math treats an open row as running until the next event, so a single orphan can
 *     render as months of phantom downtime.
 *
 * It also blocks this job's original purpose. MonitorService.refreshMonitorCurrentStatus
 * reads up to two open rows, newest startsAt first, and writes nothing unless exactly one
 * comes back: with several open rows there is no telling which is the true current one
 * (createdAt is DB-side now() and startsAt is the worker pod's clock, and on real data the two
 * orderings disagree), so it refuses to guess rather than copy an orphan's status onto the
 * monitor. A refresh therefore only does anything AFTER the monitor's stale rows are closed,
 * when exactly one open row remains. That is the order used below, and the refresh is
 * deliberately limited to monitors this run actually repaired.
 */

RunCron(
  "Monitor:KeepCurrentStateConsistent",
  { schedule: EVERY_DAY, runOnStartup: true },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    /*
     * The repair, then the restore: a failure in one does not keep the
     * other from running, and the run ends as failed (#12930).
     */
    try {
      const result: RepairStaleOpenRowsResult =
        await MonitorStatusTimelineReconciler.repairStaleOpenRows({});

      if (result.repaired > 0) {
        /*
         * Warn rather than log: once the backlog has been cleared, a steady state run should
         * repair nothing. A non-zero count on a later run means the write path is still leaking
         * orphaned open rows and someone should look at it.
         */
        logger.warn(
          `Monitor:KeepCurrentStateConsistent - repaired ${result.repaired} stale open monitor status timeline row(s) across ${result.repairedMonitorIds.length} monitor(s) (${result.scanned} open row(s) examined, ${result.monitorsWithStaleRows} monitor(s) affected). A non-zero count once the backlog is cleared means the write path is still creating orphaned rows.`,
        );
      } else {
        logger.debug(
          `Monitor:KeepCurrentStateConsistent - no stale open monitor status timeline rows found (${result.scanned} open row(s) examined).`,
        );
      }

      if (result.failedMonitorIds.length > 0) {
        logger.error(
          `Monitor:KeepCurrentStateConsistent - failed to reconcile ${result.failedMonitorIds.length} monitor(s): ${result.failedMonitorIds
            .map((monitorId: ObjectID) => {
              return monitorId.toString();
            })
            .join(", ")}`,
        );
      }

      report.partial({
        failed: result.failedMonitorIds.length,
        done: result.monitorsWithStaleRows - result.failedMonitorIds.length,
        what: "monitors with stale open status timeline rows",
      });

      /*
       * Now that each repaired monitor has exactly one open row, its current status can be
       * resolved unambiguously. Monitors that failed to reconcile are intentionally skipped -
       * they still have several open rows, so refreshing them could pin the wrong status.
       *
       * A monitor can be in BOTH sets: repairedMonitorIds records any successful batch, and a
       * multi-batch backlog that fails in a LATER round leaves the monitor repaired-then-failed
       * with open rows remaining. Those must be skipped too, so failed always wins.
       */
      const failedMonitorIdSet: Set<string> = new Set<string>(
        result.failedMonitorIds.map((monitorId: ObjectID) => {
          return monitorId.toString();
        }),
      );

      const monitorIdsSafeToRefresh: Array<ObjectID> =
        result.repairedMonitorIds.filter((monitorId: ObjectID) => {
          return !failedMonitorIdSet.has(monitorId.toString());
        });

      let refreshesFailed: number = 0;
      let firstRefreshError: unknown = undefined;

      for (const monitorId of monitorIdsSafeToRefresh) {
        try {
          await MonitorService.refreshMonitorCurrentStatus(monitorId);
        } catch (err) {
          logger.error(
            `Error in Monitor:KeepCurrentStateConsistent job while refreshing current status for monitor ${monitorId.toString()}`,
          );
          logger.error(err);

          if (refreshesFailed === 0) {
            firstRefreshError = err;
          }

          refreshesFailed += 1;
          continue;
        }
      }

      report.partial({
        failed: refreshesFailed,
        done: monitorIdsSafeToRefresh.length - refreshesFailed,
        what: "current status refreshes",
        error: firstRefreshError,
      });
    } catch (err) {
      logger.error("Error in Monitor:KeepCurrentStateConsistent job");
      report.failed(err);
    }

    /*
     * A monitor with no status timeline left is gray on every status page, whatever its
     * status. Its own current status is recorded again as one row (see
     * MonitorStatusTimelineReconciler.restoreMissingStatusTimelines): the monitors OneUptime
     * Cloud's old 120 day purge emptied, and any whose first row was never written. Its own
     * try: a failure here must not hide the repair above, nor the other way round.
     */
    try {
      const restored: RestoreMissingStatusTimelinesResult =
        await MonitorStatusTimelineReconciler.restoreMissingStatusTimelines({});

      if (restored.restored > 0) {
        /*
         * Warn rather than log: once the monitors emptied before are restored, a run should
         * restore nothing. A non-zero count later means something deletes a monitor's last
         * status row, or a first row went unwritten, and someone should look at it.
         */
        const named: Array<string> = restored.restoredMonitorIds
          .slice(0, MONITORS_NAMED_IN_LOG)
          .map((monitorId: ObjectID) => {
            return monitorId.toString();
          });
        const unnamed: number = restored.restored - named.length;

        logger.warn(
          `Monitor:KeepCurrentStateConsistent - restored the current status of ${restored.restored} monitor(s) that had no status timeline left: ${named.join(", ")}${unnamed > 0 ? ` and ${unnamed} more` : ""}.`,
        );
      }
    } catch (err) {
      logger.error(
        "Error in Monitor:KeepCurrentStateConsistent job while restoring the status of monitors with no status timeline",
      );
      report.failed(err);
    }
  },
);
