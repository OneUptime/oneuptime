import { translationKey } from "../Translator";

/*
 * THE FAILED JOBS A QUEUE KEEPS, AND WHAT A MASTER ADMIN DOES WITH THEM
 * (#12933).
 *
 * A job that failed for good stays in its queue's failed jobs. A master
 * admin retries them - each runs once more - or discards them on OneUptime
 * Health, every queue's or those of one job, on every edition:
 *
 *   POST /api/admin/health/queues/<queue>/failed-jobs/retry    { job? }
 *   POST /api/admin/health/queues/<queue>/failed-jobs/discard  { job? }
 *
 * Each use is recorded in OneUptime Health > Instance Logs.
 *
 * The audit log's queue (AuditLogWrite) matters most: its failed jobs hold
 * entries ClickHouse never stored, kept nowhere else. The startup sweep
 * leaves them (Queue.keepsFailedJobsOnStartup), and while there are any,
 * the doctor says so (AuditLogEntriesNotStored), with how many.
 *
 * Pure, with no Node or browser APIs: the server, the doctor and the Admin
 * Dashboard all read it.
 */

export enum QueueFailedJobsAction {
  Retry = "retry",
  Discard = "discard",
}

// The field of the request's body that names one job: its failures' name (getJobGroupName).
export const QUEUE_FAILED_JOBS_JOB_FIELD: string = "job";

// What the routes answer: what was done, to which jobs, and how many.
export interface QueueFailedJobsActionAnswer {
  queue: string;
  // The job named, or null for every failed job of the queue.
  job: string | null;
  action: QueueFailedJobsAction;
  // How many failed jobs went back to wait, or were removed.
  count: number;
}

// The audit log's queue (QueueName.AuditLogWrite).
export const AUDIT_LOG_WRITE_QUEUE_NAME: string = "AuditLogWrite";

/*
 * "12 audit log entries": each failed job holds one entry or more - up to
 * AuditLogWriteQueue.MAX_ENTRIES_PER_JOB of a change of many records - so
 * the words say "at least" the number of jobs. Counting the entries
 * themselves would read each job's data.
 */
export const INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} audit log entry"),
  other: translationKey("{{count}} audit log entries"),
};

// The admin path of a queue's actions, under the API's /api.
export function getQueueFailedJobsActionRoute(
  queue: string,
  action: QueueFailedJobsAction,
): string {
  return `/admin/health/queues/${encodeURIComponent(queue)}/failed-jobs/${action}`;
}

const toCount: (value: unknown) => number = (value: unknown): number => {
  const count: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

// The answer of a route, as the Admin Dashboard reads it: null for what is not one.
export function parseQueueFailedJobsActionAnswer(
  value: unknown,
): QueueFailedJobsActionAnswer | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const row: Record<string, unknown> = value as Record<string, unknown>;
  const action: unknown = row["action"];

  if (
    typeof row["queue"] !== "string" ||
    !Object.values(QueueFailedJobsAction).includes(
      action as QueueFailedJobsAction,
    )
  ) {
    return null;
  }

  return {
    queue: row["queue"],
    job: typeof row["job"] === "string" && row["job"] ? row["job"] : null,
    action: action as QueueFailedJobsAction,
    count: toCount(row["count"]),
  };
}

export default class QueueFailedJobsHealthUtil {
  /*
   * How many failed jobs the audit log's queue keeps: each holds entries
   * ClickHouse never stored. 0 when it keeps none, when its count could not
   * be read, or from a reader that does not count them.
   */
  public static getAuditLogWritesKept(
    queues: ReadonlyArray<{
      name: string;
      failed?: number | null | undefined;
    }>,
  ): number {
    const queue: { failed?: number | null | undefined } | undefined =
      queues.find((entry: { name: string }): boolean => {
        return entry.name === AUDIT_LOG_WRITE_QUEUE_NAME;
      });

    return toCount(queue?.failed);
  }
}
