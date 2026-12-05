import InstanceHealthLogService from "../Services/InstanceHealthLogService";
import logger, { OPERATOR_NOTICE } from "./Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../Models/DatabaseModels/InstanceHealthLog";
import {
  QueueFailedJobsAction,
  QueueFailedJobsActionAnswer,
} from "../../Types/InstallationHealth/QueueFailedJobsHealth";

/*
 * THE AUDIT TRAIL OF FAILED JOBS RETRIED OR DISCARDED (#12933).
 *
 * A retry runs jobs again - notifications sent twice, a workflow run again
 * - and a discard removes what may be stored nowhere else, such as the
 * audit log's entries ClickHouse never stored. So each use is recorded
 * where master admins read what was done to this install: OneUptime Health
 * > Instance Logs (InstanceHealthLog), on every edition, with who did it,
 * to which queue's jobs, and how many. And in the server's log, whatever
 * LOG_LEVEL is, as a master admin's other actions are (RaisedLogLevelAudit).
 * Entries are only added, never changed.
 */

const EVENT_TYPES: Record<QueueFailedJobsAction, InstanceHealthLogEventType> = {
  [QueueFailedJobsAction.Retry]: InstanceHealthLogEventType.FailedJobsRetried,
  [QueueFailedJobsAction.Discard]:
    InstanceHealthLogEventType.FailedJobsDiscarded,
};

// Who did it, as a sentence starts with them.
const whoDid: (userId: string | null | undefined) => string = (
  userId: string | null | undefined,
): string => {
  return userId ? `Master admin ${userId}` : "A master admin";
};

// "12 failed jobs of the AuditLogWrite queue", "1 failed Workflow:<id> job of the Workflow queue".
const describeJobs: (answer: QueueFailedJobsActionAnswer) => string = (
  answer: QueueFailedJobsActionAnswer,
): string => {
  const jobs: string = answer.count === 1 ? "job" : "jobs";

  return answer.job
    ? `${answer.count} failed ${answer.job} ${jobs} of the ${answer.queue} queue`
    : `${answer.count} failed ${jobs} of the ${answer.queue} queue`;
};

// The entry's message, in English, as Instance Logs keeps it.
export function getQueueFailedJobsAuditMessage(data: {
  answer: QueueFailedJobsActionAnswer;
  userId: string | null | undefined;
}): string {
  if (data.answer.action === QueueFailedJobsAction.Retry) {
    return `${whoDid(data.userId)} retried ${describeJobs(data.answer)}: each runs once more.`;
  }

  return `${whoDid(data.userId)} discarded ${describeJobs(data.answer)}: each was removed with its data.`;
}

export default class QueueFailedJobsAudit {
  public static async record(data: {
    answer: QueueFailedJobsActionAnswer;
    userId: string | null | undefined;
  }): Promise<void> {
    const message: string = getQueueFailedJobsAuditMessage(data);

    logger.info(message, OPERATOR_NOTICE);

    const log: InstanceHealthLog = new InstanceHealthLog();
    log.eventType = EVENT_TYPES[data.answer.action];
    log.status = InstanceHealthLogStatus.Succeeded;
    log.message = message;
    log.metadata = {
      action: data.answer.action,
      queue: data.answer.queue,
      job: data.answer.job,
      count: data.answer.count,
      byUserId: data.userId || null,
    };
    log.completedAt = new Date();

    await InstanceHealthLogService.create({
      data: log,
      props: { isRoot: true },
    });
  }
}
