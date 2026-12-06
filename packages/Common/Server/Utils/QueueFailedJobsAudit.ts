import InstanceHealthLogService from "../Services/InstanceHealthLogService";
import logger, { OPERATOR_NOTICE } from "./Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../Models/DatabaseModels/InstanceHealthLog";
import {
  QUEUE_FAILED_JOBS_AUDIT_WORDS,
  InstanceHealthLogWords,
  getInstanceHealthLogColumns,
  getInstanceHealthLogEnglish,
  getInstanceHealthLogWho,
} from "../../Types/InstallationHealth/InstanceHealthLogWords";
import {
  QueueFailedJobsAction,
  QueueFailedJobsActionAnswer,
} from "../../Types/InstallationHealth/QueueFailedJobsHealth";
import { JSONObject } from "../../Types/JSON";
import { PluralTemplate } from "../../Types/Translator";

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

/*
 * The entry's words (#12803): "Master admin <id> retried 12 failed jobs of
 * the AuditLogWrite queue", or "1 failed Workflow:<id> job of the Workflow
 * queue", which Instance Logs writes in the reader's language.
 */
export function getQueueFailedJobsAuditWords(data: {
  answer: QueueFailedJobsActionAnswer;
  userId: string | null | undefined;
}): InstanceHealthLogWords {
  const isRetry: boolean = data.answer.action === QueueFailedJobsAction.Retry;
  const plural: PluralTemplate = data.answer.job
    ? isRetry
      ? QUEUE_FAILED_JOBS_AUDIT_WORDS.retriedOfJob
      : QUEUE_FAILED_JOBS_AUDIT_WORDS.discardedOfJob
    : isRetry
      ? QUEUE_FAILED_JOBS_AUDIT_WORDS.retried
      : QUEUE_FAILED_JOBS_AUDIT_WORDS.discarded;

  return {
    template: plural.other,
    values: {
      who: getInstanceHealthLogWho(data.userId),
      count: data.answer.count,
      queue: data.answer.queue,
      ...(data.answer.job ? { job: data.answer.job } : {}),
    },
  };
}

// The entry's message, in English, as Instance Logs keeps it.
export function getQueueFailedJobsAuditMessage(data: {
  answer: QueueFailedJobsActionAnswer;
  userId: string | null | undefined;
}): string {
  return getInstanceHealthLogEnglish(getQueueFailedJobsAuditWords(data));
}

export default class QueueFailedJobsAudit {
  public static async record(data: {
    answer: QueueFailedJobsActionAnswer;
    userId: string | null | undefined;
  }): Promise<void> {
    const words: InstanceHealthLogWords = getQueueFailedJobsAuditWords(data);
    const message: string = getInstanceHealthLogEnglish(words);
    const columns: { messageTemplate: string; messageValues: JSONObject } =
      getInstanceHealthLogColumns(words);

    logger.info(message, OPERATOR_NOTICE);

    const log: InstanceHealthLog = new InstanceHealthLog();
    log.eventType = EVENT_TYPES[data.answer.action];
    log.status = InstanceHealthLogStatus.Succeeded;
    log.message = message;
    log.messageTemplate = columns.messageTemplate;
    log.messageValues = columns.messageValues;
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
