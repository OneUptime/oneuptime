import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { WorkflowTimeoutInMs } from "Common/Server/EnvironmentConfig";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";

const BATCH_SIZE: number = 500;

/*
 * Minimum age before a WorkflowStatus.Running row is reaped as an abandoned
 * zombie (e.g., worker OOMKill or Valkey restart mid-execution). Scales to
 * 2x WorkflowTimeoutInMs when operators configure a longer workflow budget.
 */
export const MIN_RUNNING_STALE_TIMEOUT_MS: number = 10 * 60 * 1000;

export function getRunningWorkflowStaleThresholdMs(
  workflowTimeoutInMs: number = WorkflowTimeoutInMs,
): number {
  const safeTimeoutMs: number =
    Number.isFinite(workflowTimeoutInMs) && workflowTimeoutInMs > 0
      ? workflowTimeoutInMs
      : 0;

  return Math.max(safeTimeoutMs * 2, MIN_RUNNING_STALE_TIMEOUT_MS);
}

RunCron(
  "Workflow:TimeoutJobs",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    // Timeout all workflows that have been scheduled for more than 5 minutes.
    let stalledAfterId: string | null = null;

    while (!deadline.hasPassed()) {
      const stalledWorkflowLogs: Array<WorkflowLog> =
        await WorkflowLogService.findAllBy({
          query: {
            createdAt: QueryHelper.lessThan(OneUptimeDate.getSomeMinutesAgo(5)),
            workflowStatus: WorkflowStatus.Scheduled,
            ...(stalledAfterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(stalledAfterId)) }
              : {}),
          },
          select: {
            _id: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (stalledWorkflowLogs.length === 0) {
        break;
      }

      /*
       * Status stamps use the hookless fast-path without selecting `logs` TEXT
       * blobs into worker memory: WorkflowLog has no workflow/audit/realtime
       * decorators and no service update hooks.
       */
      for (const stalledWorkflowLog of stalledWorkflowLogs) {
        if (deadline.hasPassed()) {
          break;
        }

        if (!stalledWorkflowLog.id) {
          continue;
        }

        await WorkflowLogService.markTimedOutWithoutSelectingLogs({
          id: stalledWorkflowLog.id,
          expectedStatus: WorkflowStatus.Scheduled,
          logLine: ` \n ${OneUptimeDate.getCurrentDateAsFormattedString({
            showSeconds: true,
          })}: Workflow was not picked up by the runner and has timed out.`,
        });
      }

      const lastId: string | undefined =
        stalledWorkflowLogs[stalledWorkflowLogs.length - 1]?._id?.toString();

      if (stalledWorkflowLogs.length < BATCH_SIZE || !lastId) {
        break;
      }

      stalledAfterId = lastId;
    }

    /*
     * Fail runs that have been Waiting (suspended by a Sleep step) well past
     * their scheduled resume time. This guards against a dropped/lost delayed
     * resume job (e.g. Redis was flushed) leaving a run parked forever. The 10
     * minute grace beyond resumeAt avoids racing the normal resume.
     */
    let waitingAfterId: string | null = null;

    while (!deadline.hasPassed()) {
      const stuckWaitingWorkflowLogs: Array<WorkflowLog> =
        await WorkflowLogService.findAllBy({
          query: {
            workflowStatus: WorkflowStatus.Waiting,
            resumeAt: QueryHelper.lessThan(OneUptimeDate.getSomeMinutesAgo(10)),
            ...(waitingAfterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(waitingAfterId)) }
              : {}),
          },
          select: {
            _id: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (stuckWaitingWorkflowLogs.length === 0) {
        break;
      }

      for (const stuckWaitingWorkflowLog of stuckWaitingWorkflowLogs) {
        if (deadline.hasPassed()) {
          break;
        }

        if (!stuckWaitingWorkflowLog.id) {
          continue;
        }

        await WorkflowLogService.markTimedOutWithoutSelectingLogs({
          id: stuckWaitingWorkflowLog.id,
          expectedStatus: WorkflowStatus.Waiting,
          completedAt: OneUptimeDate.getCurrentDate(),
          clearResumeState: true,
          logLine: ` \n ${OneUptimeDate.getCurrentDateAsFormattedString({
            showSeconds: true,
          })}: Workflow was waiting to resume but the resume job was not picked up in time. Marking as failed.`,
        });
      }

      const lastId: string | undefined =
        stuckWaitingWorkflowLogs[
          stuckWaitingWorkflowLogs.length - 1
        ]?._id?.toString();

      if (stuckWaitingWorkflowLogs.length < BATCH_SIZE || !lastId) {
        break;
      }

      waitingAfterId = lastId;
    }

    /*
     * Reap zombie runs left in WorkflowStatus.Running after a worker OOMKill,
     * crash, or Valkey restart. We key off `updatedAt` (not `startedAt` or
     * `createdAt`) because a workflow that resumed after a long Sleep step
     * keeps its original `startedAt` while stamping a fresh `updatedAt` when
     * it transitions back into Running.
     */
    const runningStaleThresholdMs: number =
      getRunningWorkflowStaleThresholdMs(WorkflowTimeoutInMs);
    const runningCutoff: Date = new Date(
      OneUptimeDate.getCurrentDate().getTime() - runningStaleThresholdMs,
    );
    let runningAfterId: string | null = null;

    while (!deadline.hasPassed()) {
      const stuckRunningWorkflowLogs: Array<WorkflowLog> =
        await WorkflowLogService.findAllBy({
          query: {
            workflowStatus: WorkflowStatus.Running,
            updatedAt: QueryHelper.lessThan(runningCutoff),
            ...(runningAfterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(runningAfterId)) }
              : {}),
          },
          select: {
            _id: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (stuckRunningWorkflowLogs.length === 0) {
        break;
      }

      for (const stuckRunningWorkflowLog of stuckRunningWorkflowLogs) {
        if (deadline.hasPassed()) {
          break;
        }

        if (!stuckRunningWorkflowLog.id) {
          continue;
        }

        await WorkflowLogService.markTimedOutWithoutSelectingLogs({
          id: stuckRunningWorkflowLog.id,
          expectedStatus: WorkflowStatus.Running,
          completedAt: OneUptimeDate.getCurrentDate(),
          clearResumeState: true,
          logLine: ` \n ${OneUptimeDate.getCurrentDateAsFormattedString({
            showSeconds: true,
          })}: Workflow execution timed out because the worker stopped before completing it.`,
        });
      }

      const lastId: string | undefined =
        stuckRunningWorkflowLogs[
          stuckRunningWorkflowLogs.length - 1
        ]?._id?.toString();

      if (stuckRunningWorkflowLogs.length < BATCH_SIZE || !lastId) {
        break;
      }

      runningAfterId = lastId;
    }
  },
);
