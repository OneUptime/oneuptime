import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import MonitorStatusTimelineService from "Common/Server/Services/MonitorStatusTimelineService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorStatusChangeFollowUp, {
  MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
} from "Common/Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * A monitor's follow-up job (MonitorStatusChangeFollowUp, #12321): the
 * status changes a result's evaluation made wait in the monitor's line, and
 * this follows them up in order - the network-site bridge for the one still
 * current, the feed item and its Slack/Teams post for every one
 * (MonitorStatusTimelineService.followUpWaitingStatusChanges). One runs at
 * a time per monitor, and one waits.
 *
 * A run that fails is tried again by BullMQ, after a backoff. Should its
 * last attempt fail, it first queues the monitor's next job, a while later,
 * so the status changes still waiting are never left without one.
 */
export async function followUpMonitorStatusChanges(
  job?: QueueJob,
  deadline: JobDeadline = JobDeadline.none(),
): Promise<void> {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const monitorIdText: unknown = data["monitorId"];

  if (typeof monitorIdText !== "string" || !monitorIdText) {
    logger.warn(
      `${MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: a job that does not say which monitor it is for was dropped.`,
    );
    return;
  }

  const monitorId: ObjectID = new ObjectID(monitorIdText);
  const isFinalAttempt: boolean = job ? isFinalAttemptOf(job) : true;

  try {
    await MonitorStatusTimelineService.followUpWaitingStatusChanges({
      monitorId: monitorId,
      isFinalAttempt: isFinalAttempt,
      deadline: deadline,
    });
  } catch (err) {
    if (isFinalAttempt) {
      await queueNextJobLater(monitorId);
    }

    throw err;
  }
}

/*
 * Whether this run of the job is its last: BullMQ fails it for good if this
 * one throws (attemptsMade counts the attempts that failed before it).
 */
export function isFinalAttemptOf(job: QueueJob): boolean {
  const attempts: number = Number(job.opts?.attempts) || 1;
  const failedBefore: number = Number(job.attemptsMade) || 0;

  return failedBefore + 1 >= attempts;
}

/*
 * Best effort: should even this fail - Valkey is down - the status changes
 * wait for the monitor's next status change, whose job follows them up.
 */
async function queueNextJobLater(monitorId: ObjectID): Promise<void> {
  try {
    await MonitorStatusChangeFollowUp.queueJob({
      monitorId: monitorId,
      delayInMs: MonitorStatusChangeFollowUp.RETRY_LATER_MS,
    });
  } catch (err) {
    logger.error(
      `${MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: could not queue the next follow-up job of monitor ${monitorId.toString()}; its waiting status changes are followed up after its next status change: ${err}`,
    );
  }
}

JobDictionary.setJobFunction(
  MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
  followUpMonitorStatusChanges,
);
