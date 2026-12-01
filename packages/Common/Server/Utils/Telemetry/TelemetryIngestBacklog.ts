import Queue, { QueueJob, QueueName } from "../../Infrastructure/Queue";
import Redis from "../../Infrastructure/Redis";
import CaptureSpan from "./CaptureSpan";
import { OPEN_GAP_MAX_TRUST_MS } from "../../../Utils/Telemetry/ReceivingGaps";

/*
 * How far behind OneUptime is in storing what it has received.
 *
 * Every ingest request is accepted, put on a queue, and only becomes
 * readable once a worker has processed it. A check that judges a resource by
 * "no data in the last minute" while the queue is five minutes behind is
 * judging data OneUptime has not read yet, and ReceivingCoverage keeps it
 * from doing that: it judges up to the oldest batch still unstored.
 *
 * Two queues carry what such checks read:
 *   - Telemetry: logs, metrics and traces - a host's heartbeat among them
 *     ("Host Stopped Reporting"), every telemetry monitor's data.
 *   - MonitorIngest: probe results, incoming requests, server monitors'
 *     reports (moved out of Telemetry, #11744).
 *
 * In each, a batch is unstored while its job waits - in either line: work
 * with no priority, and the bulk telemetry that waits with one - and while
 * its job runs. Each line is taken in the order its jobs were added, and the
 * running jobs in the order they started, so the oldest unstored batch is
 * the oldest of the lines' heads and the job running longest.
 *
 * WHAT THIS USED TO MISS (2026-11-27). It read only the waiting lines' heads,
 * and took a head that was a retry for "cannot be told" - a retried job keeps
 * the time it was first added. A retry goes back to the end of its line, so
 * while ClickHouse refused inserts and jobs failed and were retried, the head
 * was often a retry, and the queue - eleven minutes behind - read as not
 * behind at all. Host monitors then found every host whose batches were
 * still queued silent - dozens of incidents, in waves - and heartbeat
 * monitors paged. A retried job's batch is as unstored as any other, so its
 * head counts now, at the time the batch arrived. So does a running job:
 * one whose rows the fan-in writer holds while ClickHouse refuses them runs
 * for as long as that lasts. A job running for longer than an hour is taken
 * for stuck, not for a backlog, the trust OneUptime gives any gap it cannot
 * see the end of (OPEN_GAP_MAX_TRUST_MS).
 */
export const INGEST_QUEUES_READ_BY_CHECKS: ReadonlyArray<QueueName> = [
  QueueName.Telemetry,
  QueueName.MonitorIngest,
];

export default class TelemetryIngestBacklog {
  /*
   * When the oldest batch still unstored was added to its queue, or null
   * when nothing is waiting or running, or no queue can be read.
   *
   * Three Redis reads a queue (each line's oldest job, and the job running
   * longest), all at once; callers cache the answer (ReceivingCoverage).
   */
  @CaptureSpan()
  public static async getOldestWaitingSince(
    now?: Date | undefined,
  ): Promise<Date | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    const nowMs: number = (now ?? new Date()).getTime();

    const oldestByQueue: Array<Date | null> = await Promise.all(
      INGEST_QUEUES_READ_BY_CHECKS.map(
        (queueName: QueueName): Promise<Date | null> => {
          return this.getOldestUnstoredIn(queueName, nowMs);
        },
      ),
    );

    return this.getOldest(oldestByQueue);
  }

  // The oldest unstored batch of one queue (see the top).
  private static async getOldestUnstoredIn(
    queueName: QueueName,
    nowMs: number,
  ): Promise<Date | null> {
    const queue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(queueName);

    const [waiting, prioritized, running]: [
      Array<QueueJob | undefined>,
      Array<QueueJob | undefined>,
      Array<QueueJob | undefined>,
    ] = (await Promise.all([
      queue.getJobs(["wait"], 0, 0, true),
      queue.getJobs(["prioritized"], 0, 0, true),
      // The active list's oldest end: the job that started longest ago.
      queue.getJobs(["active"], 0, 0, true),
    ])) as [
      Array<QueueJob | undefined>,
      Array<QueueJob | undefined>,
      Array<QueueJob | undefined>,
    ];

    return this.getOldest([
      this.getAddedAt(waiting[0]),
      this.getAddedAt(prioritized[0]),
      this.getRunningJobAddedAt(running[0], nowMs),
    ]);
  }

  /*
   * When a job was added - when its batch arrived - or null when the job
   * says nothing: none, or no time. A retried job counts at the time it was
   * first added: its batch has waited that long (see the top).
   */
  public static getAddedAt(job: QueueJob | undefined | null): Date | null {
    if (!job) {
      return null;
    }

    const addedAtMs: number = Number(job.timestamp);

    if (!Number.isFinite(addedAtMs) || addedAtMs <= 0) {
      return null;
    }

    return new Date(addedAtMs);
  }

  /*
   * getAddedAt, for a running job - or null for one running longer than
   * OPEN_GAP_MAX_TRUST_MS, taken for stuck rather than for a backlog.
   */
  public static getRunningJobAddedAt(
    job: QueueJob | undefined | null,
    nowMs: number,
  ): Date | null {
    if (!job) {
      return null;
    }

    const startedAtMs: number = Number(job.processedOn);

    if (
      Number.isFinite(startedAtMs) &&
      startedAtMs > 0 &&
      nowMs - startedAtMs > OPEN_GAP_MAX_TRUST_MS
    ) {
      return null;
    }

    return this.getAddedAt(job);
  }

  // The earliest of the times that say something, or null when none does.
  public static getOldest(times: Array<Date | null>): Date | null {
    let oldest: Date | null = null;

    for (const time of times) {
      if (time && (!oldest || time.getTime() < oldest.getTime())) {
        oldest = time;
      }
    }

    return oldest;
  }
}
