import { JSONObject } from "../JSON";

/*
 * WHY BACKGROUND JOBS FAILED, ON EVERY EDITION (#12785).
 *
 * OneUptime Health says when a queue's jobs pile up (QueueBacklog), and
 * the reasons its jobs failed are often what explains it. Only the
 * Enterprise Edition's Background Queues page showed them: a Community
 * admin had to download the support bundle to read them. The Background
 * Queues page now shows, on every edition, each queue with failed jobs:
 * how many failed and wait, and the reasons its latest failed jobs gave,
 * grouped, with how many gave each and when the last did
 * (GET /admin/health/queue-failures). Only the reasons, with secrets
 * masked: never a job's data.
 */

export interface QueueFailureReason {
  // The reason's first line, as the jobs gave it; null for a job that gave none.
  reason: string | null;
  // How many of the latest failed jobs gave it.
  count: number;
  lastFailedAt: string | null;
}

export interface QueueFailures {
  queueName: string;
  failed: number | null;
  waiting: number | null;
  // The most frequent first: at most QUEUE_FAILURE_REASONS_LISTED.
  reasons: Array<QueueFailureReason>;
}

export interface QueueFailuresAnswer {
  // False while Valkey, which holds the queues, does not answer.
  checked: boolean;
  // The queues with failed jobs, the most failed first.
  queues: Array<QueueFailures>;
  // The queues whose jobs could not be read, so none is said to have no failed job.
  unreadQueues: Array<string>;
}

// How many of each queue's latest failed jobs are read.
export const QUEUE_FAILED_JOBS_READ: number = 25;

export const QUEUE_FAILURE_REASONS_LISTED: number = 5;

// As much of a reason as the page shows.
export const QUEUE_FAILURE_REASON_LENGTH: number = 300;

export const UNCHECKED_QUEUE_FAILURES: QueueFailuresAnswer = {
  checked: false,
  queues: [],
  unreadQueues: [],
};

const FIRST_LINE: RegExp = /^[^\r\n]*/;

// A reason's first line, at most QUEUE_FAILURE_REASON_LENGTH long, or null.
const firstLineOf: (reason: string | null) => string | null = (
  reason: string | null,
): string | null => {
  const firstLine: string = ((reason || "").match(FIRST_LINE)?.[0] || "")
    .trim()
    .substring(0, QUEUE_FAILURE_REASON_LENGTH);

  return firstLine || null;
};

/*
 * A queue's latest failed jobs, by the reason each gave: its first line,
 * so jobs that failed the same way with different stacks read as one
 * reason. The most frequent first, then the latest.
 */
export const groupQueueFailureReasons: (
  jobs: ReadonlyArray<{ failedReason: string | null; failedAt: string | null }>,
) => Array<QueueFailureReason> = (
  jobs: ReadonlyArray<{ failedReason: string | null; failedAt: string | null }>,
): Array<QueueFailureReason> => {
  const byReason: Map<string | null, QueueFailureReason> = new Map();

  for (const job of jobs) {
    const reason: string | null = firstLineOf(job.failedReason);
    const known: QueueFailureReason | undefined = byReason.get(reason);

    if (!known) {
      byReason.set(reason, {
        reason,
        count: 1,
        lastFailedAt: job.failedAt,
      });
      continue;
    }

    known.count += 1;

    if (
      job.failedAt &&
      (!known.lastFailedAt || job.failedAt > known.lastFailedAt)
    ) {
      known.lastFailedAt = job.failedAt;
    }
  }

  return Array.from(byReason.values())
    .sort((a: QueueFailureReason, b: QueueFailureReason): number => {
      if (a.count !== b.count) {
        return b.count - a.count;
      }

      return (b.lastFailedAt || "").localeCompare(a.lastFailedAt || "");
    })
    .slice(0, QUEUE_FAILURE_REASONS_LISTED);
};

const readString: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const count: number =
    typeof value === "number" ? value : Number(readString(value) ?? NaN);

  return Number.isFinite(count) && count >= 0 ? Math.floor(count) : null;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const listOf: (value: unknown) => Array<unknown> = (
  value: unknown,
): Array<unknown> => {
  return Array.isArray(value) ? value : [];
};

/*
 * The answer of GET /admin/health/queue-failures, read in a browser, or
 * null when it is not one. A queue without its name, or a reason without
 * a count, is left out.
 */
export const parseQueueFailuresAnswer: (
  value: unknown,
) => QueueFailuresAnswer | null = (
  value: unknown,
): QueueFailuresAnswer | null => {
  if (!isObject(value) || typeof value["checked"] !== "boolean") {
    return null;
  }

  const queues: Array<QueueFailures> = [];

  for (const row of listOf(value["queues"])) {
    if (!isObject(row)) {
      continue;
    }

    const queueName: string | null = readString(row["queueName"]);

    if (!queueName) {
      continue;
    }

    const reasons: Array<QueueFailureReason> = [];

    for (const entry of listOf(row["reasons"])) {
      if (!isObject(entry)) {
        continue;
      }

      const count: number | null = readCount(entry["count"]);

      if (count) {
        reasons.push({
          reason: readString(entry["reason"]),
          count,
          lastFailedAt: readString(entry["lastFailedAt"]),
        });
      }
    }

    queues.push({
      queueName,
      failed: readCount(row["failed"]),
      waiting: readCount(row["waiting"]),
      reasons,
    });
  }

  return {
    checked: value["checked"],
    queues,
    unreadQueues: listOf(value["unreadQueues"])
      .map(readString)
      .filter((queueName: string | null): queueName is string => {
        return queueName !== null;
      }),
  };
};
