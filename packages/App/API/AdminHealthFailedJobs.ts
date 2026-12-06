import { SUPPORT_QUEUE_NAMES } from "./AdminHealthProbes";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueFailedJobs from "Common/Server/Infrastructure/QueueFailedJobs";
import { readMasterAdminUserId } from "Common/Server/Middleware/MasterAdminUser";
import { ExpressRequest } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import QueueFailedJobsAudit from "Common/Server/Utils/QueueFailedJobsAudit";
import BadDataException from "Common/Types/Exception/BadDataException";
import { QUEUE_JOB_NAME_MAX_LENGTH } from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import {
  QUEUE_FAILED_JOBS_JOB_FIELD,
  QueueFailedJobsAction,
  QueueFailedJobsActionAnswer,
} from "Common/Types/InstallationHealth/QueueFailedJobsHealth";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * RETRY OR DISCARD THE FAILED JOBS A QUEUE KEEPS, FOR ONEUPTIME HEALTH
 * (#12933).
 *
 *   POST /api/admin/health/queues/<queue>/failed-jobs/retry    { job? }
 *   POST /api/admin/health/queues/<queue>/failed-jobs/discard  { job? }
 *
 * Every failed job of the queue, or those of the one job named - by the
 * name its failures are counted under, as the Health page lists them
 * (getJobGroupName) - retried or removed (QueueFailedJobs). Only the queues
 * OneUptime Health reports on: never arbitrary input to BullMQ. Each use is
 * recorded in OneUptime Health > Instance Logs and in the server's log
 * (QueueFailedJobsAudit); when Postgres cannot take the entry, the server's
 * log says so, and the jobs are retried or discarded all the same.
 */

// One of the queues OneUptime Health reports on, or a BadDataException.
export function getSupportQueue(requested: unknown): QueueName {
  const queueName: QueueName | undefined = SUPPORT_QUEUE_NAMES.find(
    (name: QueueName): boolean => {
      return name === requested;
    },
  );

  if (!queueName) {
    throw new BadDataException(
      `OneUptime Health reports on no queue named ${String(requested)}. Name one of its queues: ${SUPPORT_QUEUE_NAMES.join(", ")}.`,
    );
  }

  return queueName;
}

/*
 * The job the body names, by its failures' name, or null for every failed
 * job of the queue.
 */
export function getRequestedJobName(body: unknown): string | null {
  const value: unknown =
    body && typeof body === "object"
      ? (body as JSONObject)[QUEUE_FAILED_JOBS_JOB_FIELD]
      : undefined;

  if (value === undefined || value === null || value === "") {
    return null;
  }

  if (
    typeof value !== "string" ||
    !value.trim() ||
    value.length > QUEUE_JOB_NAME_MAX_LENGTH
  ) {
    throw new BadDataException(
      `"${QUEUE_FAILED_JOBS_JOB_FIELD}" must name a job as OneUptime Health lists it, in text of at most ${QUEUE_JOB_NAME_MAX_LENGTH} characters. Leave it out to act on every failed job of the queue.`,
    );
  }

  return value;
}

// Retries or discards the failed jobs, and records who did it.
export async function runFailedJobsAction(data: {
  action: QueueFailedJobsAction;
  queueName: QueueName;
  jobName: string | null;
  userId: string | null;
}): Promise<QueueFailedJobsActionAnswer> {
  const count: number =
    data.action === QueueFailedJobsAction.Retry
      ? await QueueFailedJobs.retry({
          queueName: data.queueName,
          jobName: data.jobName,
        })
      : await QueueFailedJobs.discard({
          queueName: data.queueName,
          jobName: data.jobName,
        });

  const answer: QueueFailedJobsActionAnswer = {
    queue: data.queueName,
    job: data.jobName,
    action: data.action,
    count: count,
  };

  try {
    await QueueFailedJobsAudit.record({ answer: answer, userId: data.userId });
  } catch (err) {
    logger.error(
      `Could not record in OneUptime Health > Instance Logs that the failed jobs of the ${data.queueName} queue were ${
        data.action === QueueFailedJobsAction.Retry ? "retried" : "discarded"
      }: the server's log above says so.`,
    );
    logger.error(err);
  }

  return answer;
}

// What a POST answers: the request read, the action run.
export async function answerFailedJobsAction(data: {
  action: QueueFailedJobsAction;
  req: ExpressRequest;
}): Promise<QueueFailedJobsActionAnswer> {
  const queueName: QueueName = getSupportQueue(data.req.params["queueName"]);
  const jobName: string | null = getRequestedJobName(data.req.body);
  const userId: ObjectID | undefined = readMasterAdminUserId(data.req);

  return runFailedJobsAction({
    action: data.action,
    queueName: queueName,
    jobName: jobName,
    userId: userId ? userId.toString() : null,
  });
}
