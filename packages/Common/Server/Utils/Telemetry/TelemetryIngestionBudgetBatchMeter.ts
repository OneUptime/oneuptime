import { JSONObject } from "../../../Types/JSON";
import TelemetryUsageIngestTracker from "../TelemetryUsage/TelemetryUsageIngestTracker";
import type TelemetryIngestAttribution from "./TelemetryIngestAttribution";

/*
 * Per-batch stored ClickHouse row byte accumulator shared between an ingest
 * worker job (ProcessTelemetry / ProbeSyslogIngestService) and its ingest
 * service (Logs, Traces, Metrics, Profiles, Syslog, Fluent, Security Events).
 *
 * Why this exists:
 *   The HTTP / gRPC gate admits requests using incoming wire bytes (fast,
 *   without decoding). Billing (TelemetryUsageBillingService) measures stored
 *   ClickHouse row bytes (TelemetryUsageIngestTracker.estimateRowBytes /
 *   ClickHouse `sum(byteSize(*))`), where shared OTLP resource attributes are
 *   denormalized onto every row (often 5x-50x larger than wire bytes) and
 *   drop filters / excluded metrics / team-label budget drops remove rows.
 *
 *   Instantiated ONLY when a batch actually has an ingestion budget charge to
 *   settle or resource attribution (team/label budgets / usage metrics) —
 *   unbudgeted, unattributed projects pay zero overhead.
 */
export default class TelemetryIngestionBudgetBatchMeter {
  private totalStoredBytes: number = 0;
  private hasMeasurement: boolean = false;
  private readonly attribution: TelemetryIngestAttribution | null;

  public constructor(options?: {
    attribution?: TelemetryIngestAttribution | null | undefined;
    /*
     * True when the caller will settle the project/key gate charge directly
     * to this meter's stored bytes after processing completes, so attribution
     * must not also issue a separate wire-byte gate refund.
     */
    reconcilesGateCharge?: boolean | undefined;
  }) {
    this.attribution = options?.attribution ?? null;

    if (
      this.attribution &&
      options?.reconcilesGateCharge === true &&
      typeof this.attribution.markGateChargeReconciledExternally === "function"
    ) {
      this.attribution.markGateChargeReconciledExternally();
    }
  }

  public recordRow(data: { tableName: string; row: JSONObject }): number {
    this.hasMeasurement = true;

    const bytes: number = TelemetryUsageIngestTracker.estimateBillableRowBytes({
      tableName: data.tableName,
      row: data.row,
    });

    if (bytes <= 0) {
      if (
        this.attribution &&
        typeof this.attribution.markStoredBytesMeasured === "function"
      ) {
        this.attribution.markStoredBytesMeasured();
      }
      return 0;
    }

    this.totalStoredBytes += bytes;

    if (
      this.attribution &&
      typeof this.attribution.recordStoredBytes === "function"
    ) {
      const primaryEntityId: unknown = data.row["primaryEntityId"];
      const primaryEntityType: unknown = data.row["primaryEntityType"];

      if (typeof primaryEntityId === "string" && primaryEntityId) {
        this.attribution.recordStoredBytes({
          primaryEntityId: primaryEntityId,
          primaryEntityType:
            typeof primaryEntityType === "string" ? primaryEntityType : "",
          bytes: bytes,
        });
      } else if (
        typeof this.attribution.markStoredBytesMeasured === "function"
      ) {
        this.attribution.markStoredBytesMeasured();
      }
    }

    return bytes;
  }

  public recordRows(data: {
    tableName: string;
    rows: ReadonlyArray<JSONObject>;
  }): number {
    this.hasMeasurement = true;
    let batchBytes: number = 0;

    for (const row of data.rows) {
      batchBytes += this.recordRow({
        tableName: data.tableName,
        row: row,
      });
    }

    if (
      data.rows.length === 0 &&
      this.attribution &&
      typeof this.attribution.markStoredBytesMeasured === "function"
    ) {
      this.attribution.markStoredBytesMeasured();
    }

    return batchBytes;
  }

  /*
   * Add precomputed billable stored bytes (for paths such as pushed security
   * connection alerts whose rows are built inside a helper in Common).
   */
  public recordPrecomputedBytes(bytes: number): void {
    this.hasMeasurement = true;

    if (Number.isFinite(bytes) && bytes > 0) {
      this.totalStoredBytes += Math.floor(bytes);
    }

    if (
      this.attribution &&
      typeof this.attribution.markStoredBytesMeasured === "function"
    ) {
      this.attribution.markStoredBytesMeasured();
    }
  }

  /*
   * Mark that records in this batch were intentionally dropped (by a drop
   * filter, reserved metric name, deduplication, or team/label budget) so a
   * batch that stores 0 billable rows settles to 0 rather than falling back
   * to wire bytes.
   */
  public recordDroppedRows(): void {
    this.hasMeasurement = true;

    if (
      this.attribution &&
      typeof this.attribution.markStoredBytesMeasured === "function"
    ) {
      this.attribution.markStoredBytesMeasured();
    }
  }

  public hasStoredBytesMeasurement(): boolean {
    return this.hasMeasurement;
  }

  public getTotalStoredBytes(): number {
    return this.totalStoredBytes;
  }
}
