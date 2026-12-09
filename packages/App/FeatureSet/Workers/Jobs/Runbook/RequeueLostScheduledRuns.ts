import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import QueueRunbook from "../../../Runbook/Services/QueueRunbook";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import RunbookLostRuns, {
  RUNBOOK_LOST_RUN_MAX_REQUEUES,
  RunbookLostRunsSummary,
} from "Common/Server/Utils/Runbook/RunbookLostRuns";
import ObjectID from "Common/Types/ObjectID";

/*
 * A runbook run whose queue job was lost before a worker took it - Valkey
 * restarted and kept nothing, or the job failed before the run was marked
 * Running - stayed Scheduled for good, and as a run still going it kept its
 * runbook's schedule from starting another (#12934). Every five minutes this
 * looks for the job of each run Scheduled for five minutes or more: a run
 * whose job is still in the queue is left alone, however long it waits; one
 * whose job is gone is queued again, and its page says so; one lost too
 * often, or Scheduled for a day, is failed with why (RunbookLostRuns).
 *
 * A run is queued again as it was the first time (QueueRunbook): its
 * deduplication id keeps it to one job.
 */
RunCron(
  "Runbook:RequeueLostScheduledRuns",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    const summary: RunbookLostRunsSummary =
      await RunbookLostRuns.requeueOrFailLostRuns({
        enqueue: async (runbookExecutionId: ObjectID): Promise<void> => {
          await QueueRunbook.addExecutionToQueue({
            runbookExecutionId: runbookExecutionId,
          });
        },
        deadline: deadline,
      });

    /*
     * Lost queue jobs mean the queue lost what it held: said whatever
     * LOG_LEVEL is, once a pass at most.
     */
    if (summary.requeued > 0 || summary.failed > 0) {
      logger.warn(
        `Runbook:RequeueLostScheduledRuns: ${summary.requeued} runbook run(s) were Scheduled with their job lost from the Runbook queue, and were queued again; ${summary.failed} were failed, lost after being queued again ${RUNBOOK_LOST_RUN_MAX_REQUEUES} times or a day after they were queued. A queue job is lost when Valkey restarts without keeping its data.`,
        OPERATOR_NOTICE,
      );
    }

    // A run that could not be looked at fails the run of this job (#12930), once every other was.
    report.partial({
      failed: summary.errors,
      done: summary.checked - summary.errors,
      what: "runbook runs",
      error: summary.firstError,
    });
  },
);
