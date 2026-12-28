/*
 * Why telemetry OneUptime answered 2xx was then lost (2026-11-27, #11820).
 *
 * The server records each loss (Server/Utils/Telemetry/TelemetryIngestLoss)
 * in the InstanceIngestLossPeriod ledger, with how many times each of these
 * was the reason. They live here, apart from the recorder, so what reads the
 * ledger in a browser - OneUptime Health's findings and its "Downtime and
 * lost telemetry" card (#12761) - names them as the server does.
 */
export enum TelemetryIngestLossReason {
  // ClickHouse kept refusing the batch's rows until its job ran out of tries.
  StorageRefused = "storage-refused",
  // The batch's body ran out of time in Valkey before its job ran.
  BodyExpired = "body-expired",
  /*
   * The ingest queue's Valkey lost what it held while batches were still
   * queued: it restarted without its data, was flushed, or failed over to
   * an empty replica (TelemetryQueueLossWatch, #11820).
   */
  QueueLost = "queue-lost",
  /*
   * The batch's project has scrub rules that no try of its job could read,
   * and it is never stored without them (#12550). Counted where its job
   * settles (ProcessTelemetry).
   */
  ScrubRulesUnreadable = "scrub-rules-unreadable",
}

// How many times each reason was recorded: in a flush, or in a stretch of the ledger.
export type TelemetryIngestLossReasonCounts = Partial<
  Record<TelemetryIngestLossReason, number>
>;

/*
 * Whether a reason's count is a count of lost batches. A queue that lost what
 * it held is recorded once by each process that saw it happen: how many
 * batches it held then is not known, so that count says nothing about them.
 */
export function isBatchCountOf(reason: TelemetryIngestLossReason): boolean {
  return reason !== TelemetryIngestLossReason.QueueLost;
}

// The batches a set of counts says were lost: every reason's but the queue's.
export function countLostBatches(
  counts: TelemetryIngestLossReasonCounts,
): number {
  let batches: number = 0;

  for (const reason of Object.values(TelemetryIngestLossReason)) {
    const count: unknown = counts[reason];

    if (
      isBatchCountOf(reason) &&
      typeof count === "number" &&
      Number.isFinite(count) &&
      count > 0
    ) {
      batches += Math.floor(count);
    }
  }

  return batches;
}

// Whether `value` names a reason.
export function isTelemetryIngestLossReason(
  value: unknown,
): value is TelemetryIngestLossReason {
  return (
    typeof value === "string" &&
    (Object.values(TelemetryIngestLossReason) as Array<string>).includes(value)
  );
}

/*
 * The jobs a loss of the queue's Valkey took with it, by queue: how many
 * waited in each queue that held any at the last look before it
 * (TelemetryQueueLossWatch, #12773), so the record names the notifications
 * and workflow runs lost with the telemetry. Only queues that held jobs.
 */
export type LostQueueJobs = Record<string, number>;

// The most queues one record names: far more than OneUptime has.
export const LOST_QUEUES_MAX: number = 50;

// A queue's name as BullMQ keys it: letters, digits, "-" and "_".
const QUEUE_NAME: RegExp = /^[A-Za-z0-9_-]{1,100}$/;

/*
 * The jobs by queue, read back from the ledger, a route or a process: each
 * queue named as one is, with a whole count of at least 1. Null when there
 * is none.
 */
export function readLostQueueJobs(value: unknown): LostQueueJobs | null {
  let object: unknown = value;

  if (typeof value === "string") {
    try {
      object = JSON.parse(value);
    } catch {
      return null;
    }
  }

  if (!object || typeof object !== "object" || Array.isArray(object)) {
    return null;
  }

  const jobs: LostQueueJobs = {};

  for (const [queue, count] of Object.entries(
    object as Record<string, unknown>,
  ).slice(0, LOST_QUEUES_MAX)) {
    const jobCount: number =
      typeof count === "number"
        ? count
        : typeof count === "string"
          ? Number(count)
          : NaN;

    if (QUEUE_NAME.test(queue) && Number.isFinite(jobCount) && jobCount >= 1) {
      jobs[queue] = Math.floor(jobCount);
    }
  }

  return Object.keys(jobs).length > 0 ? jobs : null;
}

/*
 * Two counts of the jobs a loss took, joined: the most each queue was seen
 * to hold. Every process that saw the loss counted the same queues, so
 * adding their counts up would count the same jobs again.
 */
export function joinLostQueueJobs(
  first: LostQueueJobs | null | undefined,
  second: LostQueueJobs | null | undefined,
): LostQueueJobs | null {
  const joined: LostQueueJobs = { ...(readLostQueueJobs(first) || {}) };

  for (const [queue, count] of Object.entries(
    readLostQueueJobs(second) || {},
  )) {
    joined[queue] = Math.max(joined[queue] || 0, count);
  }

  return readLostQueueJobs(joined);
}

/*
 * The jobs two separate losses took, added up: each loss of the queue's
 * Valkey took the jobs that waited in it then, which no other loss took.
 */
export function addLostQueueJobs(
  first: LostQueueJobs | null | undefined,
  second: LostQueueJobs | null | undefined,
): LostQueueJobs | null {
  const added: LostQueueJobs = { ...(readLostQueueJobs(first) || {}) };

  for (const [queue, count] of Object.entries(
    readLostQueueJobs(second) || {},
  )) {
    added[queue] = Math.min(
      (added[queue] || 0) + count,
      Number.MAX_SAFE_INTEGER,
    );
  }

  return readLostQueueJobs(added);
}

// The queues, the most jobs first: "WorkerNotifications (42), Workflow (3)".
export function describeLostQueueJobs(jobs: LostQueueJobs): string {
  return Object.entries(jobs)
    .sort((a: [string, number], b: [string, number]): number => {
      return b[1] - a[1] || a[0].localeCompare(b[0]);
    })
    .map(([queue, count]: [string, number]): string => {
      return `${queue} (${count})`;
    })
    .join(", ");
}
