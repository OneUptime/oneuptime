import InstanceIngestLossPeriodService, {
  IngestLossCounts,
} from "../../Services/InstanceIngestLossPeriodService";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";
import AppMetrics from "./AppMetrics";
import ReceivingCoverage from "./ReceivingCoverage";
import {
  LostQueueJobs,
  TelemetryIngestLossReason,
  TelemetryIngestLossReasonCounts,
  countLostBatches,
  describeLostQueueJobs,
  joinLostQueueJobs,
} from "../../../Types/Telemetry/TelemetryIngestLossReason";

/*
 * The reasons are kept with the types (Types/Telemetry/
 * TelemetryIngestLossReason), so the Admin Dashboard names them as this does;
 * every caller still finds them here.
 */
export { TelemetryIngestLossReason };

/*
 * Telemetry OneUptime answered 2xx and then could not store.
 *
 * On 2026-11-27 a flood of one project's metrics overloaded ClickHouse and
 * batches that had been accepted were lost. Nothing recorded it, so every
 * check that judges a resource by its silence held the missing data against
 * the resource it came from: heartbeat monitors and Host monitors paged for
 * services that were up, and the availability charts
 * showed the time unexplained.
 *
 * Now a worker that loses a batch records it here, as does a process that
 * sees the ingest queue lose what it held (TelemetryQueueLossWatch). The loss
 * is written to the InstanceIngestLossPeriod ledger, which ReceivingCoverage
 * reads as time OneUptime was not receiving: a telemetry check whose window
 * holds it waits, a "silent for N minutes" sweep does not count it, and the
 * charts shade it "Not monitored".
 *
 * Losses come in floods - thousands of jobs a minute while ClickHouse
 * refuses - so they are gathered in the process and written as one stretch at
 * most every FLUSH_INTERVAL_MS: the earliest arrival among them, up to now,
 * with how many batches were lost and how many times each reason was the
 * cause, which OneUptime Health shows (#12761). Recording never throws and
 * never waits on the database.
 *
 * Each write is logged at ERROR: it is data OneUptime accepted and lost, and
 * Docker Compose's LOG_LEVEL=ERROR dropped the warning it used to be.
 */

export const FLUSH_INTERVAL_MS: number = 5_000;

interface PendingLosses {
  earliestReceivedAtMs: number;
  lostBatches: number;
  byReason: Map<TelemetryIngestLossReason, number>;
  // The jobs the queue's Valkey took with it, by queue: the most seen (#12773).
  lostQueues: LostQueueJobs | null;
}

export default class TelemetryIngestLoss {
  private static pending: PendingLosses | null = null;
  private static flushTimer: ReturnType<typeof setTimeout> | null = null;
  private static flushInFlight: Promise<void> | null = null;
  private static shutdownHandlerRegistered: boolean = false;

  // How a stretch is written, with what was lost in it. Replaced in tests.
  public static writeLoss: (
    earliestReceivedAt: Date,
    counts?: IngestLossCounts | undefined,
  ) => Promise<unknown> = (
    earliestReceivedAt: Date,
    counts?: IngestLossCounts | undefined,
  ): Promise<unknown> => {
    return InstanceIngestLossPeriodService.recordLoss(
      earliestReceivedAt,
      counts,
    );
  };

  /*
   * A batch that reached OneUptime at `receivedAt` was lost - or, for a
   * queue that lost what it held, what it held then, with the jobs that
   * waited in each of its queues (`lostQueues`, #12773).
   */
  public static record(data: {
    receivedAt: Date;
    reason: TelemetryIngestLossReason;
    lostQueues?: LostQueueJobs | undefined;
  }): void {
    try {
      const receivedAtMs: number = new Date(data.receivedAt).getTime();
      const earliestMs: number = Number.isFinite(receivedAtMs)
        ? Math.min(receivedAtMs, Date.now())
        : Date.now();

      if (!this.pending) {
        this.pending = {
          earliestReceivedAtMs: earliestMs,
          lostBatches: 0,
          byReason: new Map(),
          lostQueues: null,
        };
      }

      this.pending.earliestReceivedAtMs = Math.min(
        this.pending.earliestReceivedAtMs,
        earliestMs,
      );
      this.pending.lostBatches++;
      this.pending.byReason.set(
        data.reason,
        (this.pending.byReason.get(data.reason) || 0) + 1,
      );

      if (data.lostQueues) {
        this.pending.lostQueues = joinLostQueueJobs(
          this.pending.lostQueues,
          data.lostQueues,
        );
      }

      /*
       * A body that ran out is counted where it is read
       * (TelemetryBodyStore, reason "expired_body").
       */
      if (data.reason === TelemetryIngestLossReason.StorageRefused) {
        AppMetrics.getIngestRejectedCounter().add(1, {
          "telemetry.signal": "unknown",
          "telemetry.surface": "fan-in",
          reason: "storage_refused",
        });
      }

      /*
       * Counted once for each process that saw the queue lose what it held.
       * How many batches the queue held is not known.
       */
      if (data.reason === TelemetryIngestLossReason.QueueLost) {
        AppMetrics.getIngestRejectedCounter().add(1, {
          "telemetry.signal": "unknown",
          "telemetry.surface": "queue",
          reason: "queue_lost",
        });
      }

      this.registerShutdownHandlerOnce();
      this.scheduleFlush();
    } catch (err) {
      logger.error("TelemetryIngestLoss: could not record a lost batch");
      logger.error(err);
    }
  }

  /*
   * Writes what has been gathered, as one stretch. Never rejects: a write
   * that fails keeps what it carried for the next one.
   */
  public static async flush(): Promise<void> {
    if (this.flushInFlight) {
      await this.flushInFlight;
    }

    const losses: PendingLosses | null = this.pending;

    if (!losses) {
      return;
    }

    this.pending = null;

    this.flushInFlight = (async (): Promise<void> => {
      try {
        const counts: IngestLossCounts = TelemetryIngestLoss.countsOf(losses);

        await this.writeLoss(new Date(losses.earliestReceivedAtMs), counts);

        // This process's own checks see the loss at once.
        ReceivingCoverage.clearCache();

        // Data OneUptime accepted and lost: an error, never a line LOG_LEVEL=ERROR drops.
        logger.error(
          `TelemetryIngestLoss: of the telemetry that reached OneUptime from ${new Date(
            losses.earliestReceivedAtMs,
          ).toISOString()} on, ${TelemetryIngestLoss.describeLost(
            counts,
          )} (${Array.from(losses.byReason.entries())
            .map(([reason, count]: [TelemetryIngestLossReason, number]) => {
              return `${reason}: ${count}`;
            })
            .join(
              ", ",
            )}). That time is recorded as time OneUptime was not receiving, so checks that rest on silence do not hold it against any resource, and OneUptime Health in the Admin Dashboard shows it.`,
        );
      } catch (err) {
        this.restore(losses);
        logger.error(
          "TelemetryIngestLoss: could not record lost telemetry in the ledger; trying again with the next flush.",
        );
        logger.error(err);
      }
    })().finally(() => {
      this.flushInFlight = null;
    });

    await this.flushInFlight;
  }

  // For tests.
  public static reset(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
    }

    this.flushTimer = null;
    this.pending = null;
    this.flushInFlight = null;
  }

  // For tests: what is gathered and not yet written.
  public static getPending(): {
    earliestReceivedAt: Date;
    lostBatches: number;
  } | null {
    return this.pending
      ? {
          earliestReceivedAt: new Date(this.pending.earliestReceivedAtMs),
          lostBatches: this.pending.lostBatches,
        }
      : null;
  }

  private static scheduleFlush(): void {
    if (this.flushTimer) {
      return;
    }

    this.flushTimer = setTimeout(() => {
      this.flushTimer = null;
      void this.flush().then(() => {
        // Losses gathered while that write was in flight go with the next.
        if (this.pending) {
          this.scheduleFlush();
        }
      });
    }, FLUSH_INTERVAL_MS);

    // Never the reason a process stays alive: shutdown flushes (below).
    this.flushTimer.unref?.();
  }

  /*
   * What a flush lost, as the ledger keeps it: the batches - every reason's
   * count but the queue's, which counts the processes that saw it lose what
   * it held - and how many times each reason was recorded.
   */
  private static countsOf(losses: PendingLosses): IngestLossCounts {
    const reasons: TelemetryIngestLossReasonCounts = {};

    for (const [reason, count] of losses.byReason) {
      reasons[reason] = count;
    }

    return {
      lostBatches: countLostBatches(reasons),
      reasons: reasons,
      ...(losses.lostQueues ? { lostQueues: { ...losses.lostQueues } } : {}),
    };
  }

  // What the log line says was lost: the batches, and the queue's contents, which were not counted.
  private static describeLost(counts: IngestLossCounts): string {
    const lost: Array<string> = [];

    if (counts.lostBatches > 0) {
      lost.push(`${counts.lostBatches} batch(es) could not be stored`);
    }

    if ((counts.reasons[TelemetryIngestLossReason.QueueLost] || 0) > 0) {
      lost.push(
        counts.lostQueues
          ? `the queue's Valkey lost every batch it held, and the jobs that waited in it, by queue: ${describeLostQueueJobs(counts.lostQueues)}`
          : "the queue's Valkey lost every batch it held",
      );
    }

    return lost.join(", and ");
  }

  private static restore(losses: PendingLosses): void {
    if (!this.pending) {
      this.pending = losses;
      return;
    }

    this.pending.earliestReceivedAtMs = Math.min(
      this.pending.earliestReceivedAtMs,
      losses.earliestReceivedAtMs,
    );
    this.pending.lostBatches += losses.lostBatches;

    for (const [reason, count] of losses.byReason) {
      this.pending.byReason.set(
        reason,
        (this.pending.byReason.get(reason) || 0) + count,
      );
    }

    this.pending.lostQueues = joinLostQueueJobs(
      this.pending.lostQueues,
      losses.lostQueues,
    );
  }

  // A worker that stops still writes the losses it gathered.
  private static registerShutdownHandlerOnce(): void {
    if (this.shutdownHandlerRegistered) {
      return;
    }

    this.shutdownHandlerRegistered = true;

    GracefulShutdown.registerHandler(
      "TelemetryIngestLoss",
      ShutdownPriority.Buffers,
      async () => {
        if (this.flushTimer) {
          clearTimeout(this.flushTimer);
          this.flushTimer = null;
        }

        await this.flush();
      },
    );
  }
}
