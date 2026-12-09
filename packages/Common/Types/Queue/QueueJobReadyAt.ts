/*
 * WHEN A JOB RUN EARLY BECAME READY (#13072).
 *
 * How long a queue's oldest job has waited is read from when it could
 * first run: when it was added, and the delay it was added with
 * (Server/Utils/InstanceHealth/InstanceCapacity's getWaitingSinceMs).
 * BullMQ keeps no other time for it. A new record's follow-up job
 * (RecordCreatedFollowUp) is added with its lease as its delay, which the
 * first steps put back while they run, and promoted once they are done: it
 * waits from then, which neither time says. So its data says it, under
 * QUEUE_JOB_READY_AT_KEY, in milliseconds since the epoch.
 *
 * Only the data of the queues named here is read: no other queue's, as a
 * telemetry job's data is its whole batch.
 *
 * Pure, and imports nothing: the server writes and reads it, and its tests
 * load it as it is. Queue names are the server's QueueName values, which
 * this cannot import.
 */

export const QUEUE_JOB_READY_AT_KEY: string = "readyAt";

// The queues whose jobs can say when they became ready.
export const QUEUES_WITH_JOB_READY_AT: ReadonlyArray<string> = [
  "RecordCreatedFollowUp",
];

/*
 * When a job became ready, from its data as its hash keeps it (JSON), or
 * null when it does not say: from then it waits.
 */
export function readQueueJobReadyAt(
  data: string | null | undefined,
): number | null {
  if (!data) {
    return null;
  }

  try {
    const parsed: unknown = JSON.parse(data);
    const readyAt: unknown =
      parsed && typeof parsed === "object" && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)[QUEUE_JOB_READY_AT_KEY]
        : null;

    return typeof readyAt === "number" &&
      Number.isFinite(readyAt) &&
      readyAt > 0
      ? readyAt
      : null;
  } catch {
    return null;
  }
}
