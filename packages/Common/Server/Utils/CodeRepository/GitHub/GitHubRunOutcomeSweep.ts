import AIRun from "../../../../Models/DatabaseModels/AIRun";
import { GitHubTaskContext } from "../../../../Types/AI/CodeFixTaskContext";
import OneUptimeDate from "../../../../Types/Date";
import logger from "../../Logger";
import GitHubInstallationBinding from "./GitHubInstallationBinding";
import GitHubRunReply, {
  GitHubOutcomeDelivery,
  GitHubOutcomeDeliveryStatus,
} from "./GitHubRunReply";

// Batch size per tick. Far above any realistic backlog; a bound, not a target.
export const SWEEP_BATCH_SIZE: number = 100;

/*
 * How far back to look. A run whose outcome could not be posted for a whole
 * day is not going to be interesting to post now, and without a horizon this
 * query re-scans every GitHub run this instance has ever finished.
 */
export const REPORT_WINDOW_HOURS: number = 24;

/*
 * One tick of AIAgent:ReportGitHubRunOutcomes: each GitHub run still owed
 * its answer, the longest waiting first, is answered in its thread, and
 * marked so it is not answered twice.
 *
 * A write GitHub did not take is told apart (#12613). One it refuses for
 * good - the thread deleted, the repository archived, the App without the
 * permission - marks the run, as a run with no usable context is marked:
 * tried every minute for a day it cost 1,440 failed writes and the
 * installation's rate limit, and changed nothing. One it may take later -
 * an outage, a rate limit - holds the run back 2, 5 and then 15 minutes at
 * a time, or until the time GitHub asked for, and the read waits for it: the
 * runs GitHub keeps failing no longer fill the batch ahead of one that just
 * finished, and every answer still lands once GitHub is back.
 */
export default class GitHubRunOutcomeSweep {
  public static async sweepOnce(data: { now: Date }): Promise<void> {
    const since: Date = OneUptimeDate.addRemoveHours(
      data.now,
      -REPORT_WINDOW_HOURS,
    );

    /*
     * Only the runs still owed an answer and due a try, the longest waiting
     * first (#12369): once every run is answered, a tick reads nothing.
     */
    const finishedRuns: Array<AIRun> =
      await GitHubRunReply.findRunsAwaitingReport({
        since: since,
        limit: SWEEP_BATCH_SIZE,
        now: data.now,
      });

    for (const run of finishedRuns) {
      await GitHubRunOutcomeSweep.reportRun({ run: run, now: data.now });
    }
  }

  private static async reportRun(data: {
    run: AIRun;
    now: Date;
  }): Promise<void> {
    const run: AIRun = data.run;

    if (!run.id || !run.projectId) {
      return;
    }

    const github: GitHubTaskContext | null =
      GitHubRunReply.needsOutcomeReport(run);

    if (!github) {
      /*
       * The context is unusable: the query leaves out the runs already
       * reported. The claim guard fails a run with an incomplete context,
       * which leaves it terminal with that same incomplete context, so
       * this is reachable; without a marker the sweep would re-select it
       * and skip it every minute for a day.
       */
      if (!GitHubRunReply.hasReportableContext(run)) {
        logger.warn(
          `GitHub run ${run.id.toString()} has no usable GitHub context to report to. Marking it so the sweep stops retrying.`,
        );

        await GitHubRunReply.markUnreportable({
          aiRunId: run.id,
          taskContext: run.taskContext,
        }).catch((error: unknown) => {
          logger.error(
            `Could not mark GitHub run ${run.id!.toString()} unreportable: ${error}`,
          );
        });
      }

      return;
    }

    try {
      /*
       * Re-derive the installation binding before writing anything. A run
       * can finish after its GitHub App was uninstalled or moved, and the
       * single app JWT will mint a token for whichever installation it is
       * handed — so "this run says installation N" is not authority to act
       * as installation N. Same rule the repository-token endpoint applies
       * (GHSA-xx95-gmcf-7q86).
       */
      const isBound: boolean =
        await GitHubInstallationBinding.isInstallationBoundToProject({
          projectId: run.projectId,
          installationId: github.installationId,
        });

      if (!isBound) {
        logger.warn(
          `Not reporting run ${run.id.toString()} to GitHub: installation ${github.installationId} is no longer bound to project ${run.projectId.toString()}. Marking it reported so the sweep does not retry forever.`,
        );

        await GitHubRunReply.markReported({
          aiRunId: run.id,
          taskContext: run.taskContext,
          github: github,
        });
        return;
      }

      const delivery: GitHubOutcomeDelivery =
        await GitHubRunReply.deliverOutcome({
          run: run,
          github: github,
          now: data.now,
        });

      if (delivery.status === GitHubOutcomeDeliveryStatus.Delivered) {
        await GitHubRunReply.markReported({
          aiRunId: run.id,
          taskContext: run.taskContext,
          github: github,
        });
        return;
      }

      if (delivery.status === GitHubOutcomeDeliveryStatus.RefusedForGood) {
        logger.warn(
          `GitHub refuses the outcome of run ${run.id.toString()} for good (${delivery.reason}). Marking it so the sweep stops retrying.`,
        );

        await GitHubRunReply.markUnreportable({
          aiRunId: run.id,
          taskContext: run.taskContext,
        });
        return;
      }

      const nextAt: Date = await GitHubRunReply.deferReport({
        aiRunId: run.id,
        taskContext: run.taskContext,
        github: github,
        now: data.now,
        retryNotBefore: delivery.retryNotBefore,
      });

      logger.info(
        `GitHub could not take the outcome of run ${run.id.toString()} (${delivery.reason}); trying again at ${nextAt.toISOString()}.`,
      );
    } catch (error) {
      /*
       * One repository's problem must not stop the rest of the sweep, and
       * an unmarked run is simply retried next tick.
       */
      logger.error(
        `Could not report GitHub run ${run.id.toString()} back to its thread: ${error}`,
      );
    }
  }
}
