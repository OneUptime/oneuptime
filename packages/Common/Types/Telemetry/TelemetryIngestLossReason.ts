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
