import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunnerJobService from "Common/Server/Services/RunnerJobService";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import {
  getRunningExecutionStuckAfter,
  STUCK_EXECUTION_GRACE_IN_MS,
} from "Common/Types/Runbook/RunbookExecutionDeadline";
import PartialEntity from "Common/Types/Database/PartialEntity";
import logger from "Common/Server/Utils/Logger";

/*
 * A runbook execution runs synchronously inside one queue job, so its only
 * keeper is the Worker holding that job. Kill that Worker — a deploy, an OOM,
 * a node eviction — and the execution is either redelivered (which the
 * dispatcher now handles idempotently) or lost. Lost means a row that says
 * Running forever: no step advances, no failure is recorded, and the person
 * who ran the runbook during an incident watches a spinner that will never
 * resolve.
 *
 * This sweep is the backstop. It fails executions that have outlived the
 * window their own steps were configured for, so an execution always reaches a
 * terminal state and always says why.
 *
 * Deliberately NOT swept:
 *  - Scheduled executions. Those are queued but not yet picked up, and with 25
 *    concurrent slots against steps that may now run for an hour each, a
 *    healthy backlog can legitimately sit Scheduled for a long time. Failing
 *    on age would kill runs that were about to start. One whose queue job
 *    was lost is queued again, or failed, by Runbook:RequeueLostScheduledRuns,
 *    which looks for its job first (#12934).
 *  - WaitingForManualStep executions. Waiting on a human is intended to be
 *    unbounded.
 */

// Bound the work per tick so one bad window cannot monopolise the Worker queue.
const MAX_EXECUTIONS_PER_RUN: number = 100;

// What an execution is read with to fail it: its steps' outputs among them.
const EXECUTION_SELECT: {
  _id: true;
  projectId: true;
  runbookNameSnapshot: true;
  stepExecutions: true;
  updatedAt: true;
  stuckAfter: true;
} = {
  _id: true,
  projectId: true,
  runbookNameSnapshot: true,
  stepExecutions: true,
  updatedAt: true,
  stuckAfter: true,
};

RunCron(
  "Runbook:TimeoutStuckExecutions",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async () => {
    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * The executions whose time has come, the one stuck longest first
     * (#12157). Every write that leaves an execution Running writes its
     * deadline with it (stuckAfter, RunRunbook), so one still inside its
     * window is never read here, nor are its steps' outputs - where the
     * sweep read the newest hundred Running executions every minute and
     * worked their deadlines out itself, and past a hundred never saw the
     * oldest, the ones most likely stuck.
     */
    const due: Array<RunbookExecution> = await RunbookExecutionService.findBy({
      query: {
        status: RunbookExecutionStatus.Running,
        stuckAfter: QueryHelper.lessThan(now),
      },
      select: EXECUTION_SELECT,
      sort: { stuckAfter: SortOrder.Ascending },
      limit: MAX_EXECUTIONS_PER_RUN,
      skip: 0,
      props: { isRoot: true },
    });

    /*
     * And, as many as are left of the run's bound, the ones no write has
     * given a deadline: Running since before stuckAfter was written. Read
     * by their age as before - a deadline is never sooner than the grace
     * period after the last write, so none past it is left out - but the
     * oldest first. Each one read is given its deadline below, so it is
     * read once.
     */
    const unstamped: Array<RunbookExecution> =
      due.length < MAX_EXECUTIONS_PER_RUN
        ? await RunbookExecutionService.findBy({
            query: {
              status: RunbookExecutionStatus.Running,
              stuckAfter: QueryHelper.isNull(),
              updatedAt: QueryHelper.lessThan(
                new Date(now.getTime() - STUCK_EXECUTION_GRACE_IN_MS),
              ),
            },
            select: EXECUTION_SELECT,
            sort: { updatedAt: SortOrder.Ascending },
            limit: MAX_EXECUTIONS_PER_RUN - due.length,
            skip: 0,
            props: { isRoot: true },
          })
        : [];

    for (const execution of [...due, ...unstamped]) {
      try {
        const stepExecutions: Array<RunbookStepExecutionState> =
          (execution.stepExecutions as unknown as Array<RunbookStepExecutionState>) ||
          [];

        /*
         * The execution's own deadline, from its steps as they are now, and
         * never in the grace period after its last write: the one judge,
         * the same rule RunRunbook keeps in stuckAfter.
         */
        const deadline: Date = getRunningExecutionStuckAfter({
          stepExecutions,
          executionUpdatedAt: execution.updatedAt || now,
        });

        if (now <= deadline) {
          /*
           * Still inside its own window, or written in the last few minutes
           * — a Worker is plausibly still on it. It had no deadline yet, or
           * an early one (a write moved it on without one, or a Worker's
           * clock is behind this one's): it is given its own, so it is read
           * again only then - unless a Worker wrote it since it was read,
           * whose write stands. Its updatedAt is left as it is: the deadline
           * is reckoned from it.
           */
          await RunbookExecutionService.updateColumnsByIdWithoutHooks({
            id: execution.id!,
            data: { stuckAfter: deadline },
            expectedData: {
              status: RunbookExecutionStatus.Running,
              stuckAfter: execution.stuckAfter || null,
            } as unknown as PartialEntity<RunbookExecution>,
            skipUpdateDateColumn: true,
          });
          continue;
        }

        /*
         * Fail the step that was in flight so the timeline names it, rather
         * than leaving a Running step under a Failed execution.
         */
        const runningStep: RunbookStepExecutionState | undefined =
          stepExecutions.find((stepExecution: RunbookStepExecutionState) => {
            return stepExecution.status === RunbookStepExecutionStatus.Running;
          });

        const stepMessage: string =
          "This step stopped being tracked because the server running it restarted or stopped responding. It may have partially run — check the target system before running this runbook again.";

        if (runningStep) {
          runningStep.status = RunbookStepExecutionStatus.Failed;
          runningStep.completedAt = now.toISOString();
          runningStep.errorMessage = stepMessage;
        }

        const failureReason: string = runningStep
          ? `Step "${runningStep.step.title}" was interrupted: ${stepMessage}`
          : "This runbook execution stopped making progress because the server running it restarted or stopped responding. Run the runbook again to retry it.";

        await RunbookExecutionService.updateOneById({
          id: execution.id!,
          data: {
            status: RunbookExecutionStatus.Failed,
            completedAt: now,
            failureReason,
            stepExecutions: stepExecutions as unknown as JSONArray,
          } as unknown as JSONObject,
          props: { isRoot: true },
        });

        /*
         * Release any agent job the execution left behind. Without this a
         * Pending job stays claimable and an agent could start a script for an
         * execution nobody is reading the result of any more.
         */
        await RunnerJobService.cancelJobsForExecution({
          runbookExecutionId: execution.id!,
        });

        logger.warn(
          `Runbook execution ${execution.id?.toString()} ("${
            execution.runbookNameSnapshot
          }") was stuck in Running past its deadline (${deadline.toISOString()}) and has been failed.`,
          { service: "workers" },
        );
      } catch (err) {
        logger.error(
          `Failed to reconcile stuck runbook execution ${execution.id?.toString()}:`,
          { service: "workers" },
        );
        logger.error(err, { service: "workers" });
      }
    }
  },
);
