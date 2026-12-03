import {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadFormat,
} from "./OtelPayloadDecoder";
import { TelemetryIngestJobData } from "../Services/Queue/TelemetryQueueService";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";

/*
 * Per-pod decompressed-byte budget semaphore for OTLP worker jobs (#11739).
 *
 * A telemetry worker runs up to TELEMETRY_CONCURRENCY (100 by default) jobs in
 * parallel, and each OTLP payload may inflate up to
 * MAX_DECOMPRESSED_OTLP_BODY_BYTES (64 MiB). Without a process-wide byte
 * ceiling, a burst of 100 large OTLP batches can hold 6.4 GiB of decompressed
 * buffers and decoded object trees simultaneously and OOM-kill the worker pod.
 *
 * This FIFO byte-weighted semaphore caps concurrent in-flight decoded bytes
 * across Logs, Traces, Metrics and Profiles jobs, and the syslog, Fluent,
 * security events and Kubernetes cost jobs whose bodies are staged as
 * theirs are (#12279):
 * - Before decoding, each job reserves its estimated footprint: the size
 *   its body declared at enqueue (decodeSizeHint, #12284), else exact
 *   ingestBytes / budget estimate when available, or a conservative upper
 *   bound for unknown-size compressed bodies.
 * - Immediately after decode, the lease is adjusted down (or up) to the actual
 *   decoded byte size via `lease.adjust(actualBytes)`, waking waiting jobs as
 *   soon as small payloads release their unused headroom while keeping large
 *   64 MiB payloads accounted for until their ingest processing completes.
 * - `run()` always releases the lease in `finally`, and `acquire()` supports
 *   optional timeouts that remove expired waiters without leaking bytes.
 */

export const DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES: number =
  256 * 1024 * 1024;

export const DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES: number =
  4 * 1024 * 1024;

export const DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES: number =
  MAX_DECOMPRESSED_OTLP_BODY_BYTES;

/*
 * What a protobuf body's decoded tree is held at, for each byte of the
 * body (#12284). Once decoded, a lease is held to the tree's estimated size
 * (estimateDecodedPayloadBytes): measured on OTLP traces, logs and metrics,
 * that is 2.2 to 3.6 times the protobuf's bytes, and about the JSON's own
 * size for a JSON body. A body reserves that before it is read, so a burst
 * of jobs is admitted at the bytes it goes on to hold.
 */
export const PROTOBUF_DECODED_BYTES_PER_BODY_BYTE: number = 3;

export function readTelemetryDecodeMaxInflightBytesFromEnv(): number {
  const raw: string | undefined =
    process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"];
  const parsed: number = parseInt(raw || "", 10);
  return !isNaN(parsed) && parsed > 0
    ? parsed
    : DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES;
}

export class TelemetryDecodeBudgetTimeoutError extends Error {
  public readonly requestedBytes: number;
  public readonly timeoutMs: number;

  public constructor(requestedBytes: number, timeoutMs: number) {
    super(
      `Timed out after ${timeoutMs}ms waiting for ${requestedBytes} bytes of telemetry decode budget.`,
    );
    this.name = "TelemetryDecodeBudgetTimeoutError";
    this.requestedBytes = requestedBytes;
    this.timeoutMs = timeoutMs;
  }
}

export interface DecodeByteLease {
  readonly bytes: number;
  adjust(newBytes: number): void;
  release(): void;
}

export interface DecodeBudgetAcquireOptions {
  timeoutMs?: number | undefined;
}

type BudgetWaiter = {
  bytes: number;
  resolve: (lease: DecodeByteLease) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout | null;
};

function normalizeBytes(value: number): number {
  if (!Number.isFinite(value) || value <= 0) {
    return 0;
  }
  return Math.floor(value);
}

export class TelemetryDecodeByteBudget {
  private readonly maxBytesLimit: number;
  private currentBytes: number = 0;
  private waiters: Array<BudgetWaiter> = [];

  public constructor(
    maxBytes: number = DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
  ) {
    this.maxBytesLimit =
      Number.isFinite(maxBytes) && maxBytes > 0
        ? Math.floor(maxBytes)
        : DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES;
  }

  public get maxBytes(): number {
    return this.maxBytesLimit;
  }

  public get inFlightBytes(): number {
    return this.currentBytes;
  }

  public get waitingCount(): number {
    return this.waiters.length;
  }

  public acquire(
    requestedBytes: number,
    options?: DecodeBudgetAcquireOptions,
  ): Promise<DecodeByteLease> {
    const bytes: number = normalizeBytes(requestedBytes);

    if (this === defaultDecodeByteBudget) {
      AppMetrics.registerDecodeBudgetGauges(() => {
        return {
          inFlightBytes: this.currentBytes,
          waitingCount: this.waiters.length,
        };
      });
    }

    if (this.waiters.length === 0 && this.canAdmit(bytes)) {
      this.currentBytes += bytes;
      return Promise.resolve(this.createLease(bytes));
    }

    const waitStartNs: bigint = process.hrtime.bigint();
    return new Promise<DecodeByteLease>(
      (
        resolve: (lease: DecodeByteLease) => void,
        reject: (err: Error) => void,
      ): void => {
        const recordWait: () => void = (): void => {
          try {
            AppMetrics.getDecodeBudgetWaitDuration().record(
              Number(process.hrtime.bigint() - waitStartNs) / 1e6,
            );
          } catch {
            // Ignore metric errors on decode budget path.
          }
        };

        const waiter: BudgetWaiter = {
          bytes,
          resolve: (lease: DecodeByteLease): void => {
            recordWait();
            resolve(lease);
          },
          reject: (err: Error): void => {
            recordWait();
            reject(err);
          },
          timer: null,
        };

        const timeoutMs: number | undefined = options?.timeoutMs;
        if (
          typeof timeoutMs === "number" &&
          Number.isFinite(timeoutMs) &&
          timeoutMs > 0
        ) {
          waiter.timer = setTimeout((): void => {
            const index: number = this.waiters.indexOf(waiter);
            if (index === -1) {
              return;
            }
            this.waiters.splice(index, 1);
            waiter.timer = null;
            /*
             * Removing a large head waiter can unblock smaller waiters queued
             * behind it.
             */
            this.drainWaiters();
            reject(new TelemetryDecodeBudgetTimeoutError(bytes, timeoutMs));
          }, timeoutMs);
          waiter.timer.unref?.();
        }

        this.waiters.push(waiter);
      },
    );
  }

  public async run<T>(
    requestedBytes: number,
    fn: (lease: DecodeByteLease) => Promise<T>,
    options?: DecodeBudgetAcquireOptions,
  ): Promise<T> {
    const lease: DecodeByteLease = await this.acquire(requestedBytes, options);
    try {
      return await fn(lease);
    } finally {
      lease.release();
    }
  }

  /*
   * Admit when the request fits inside the remaining budget, OR when nothing
   * is currently in flight so a single payload larger than maxBytes still
   * makes forward progress without deadlocking the worker.
   */
  private canAdmit(bytes: number): boolean {
    if (this.currentBytes === 0) {
      return true;
    }
    return this.currentBytes + bytes <= this.maxBytesLimit;
  }

  private createLease(initialBytes: number): DecodeByteLease {
    let heldBytes: number = initialBytes;
    let released: boolean = false;

    return {
      get bytes(): number {
        return heldBytes;
      },
      adjust: (newBytes: number): void => {
        if (released) {
          return;
        }
        const target: number = normalizeBytes(newBytes);
        const delta: number = target - heldBytes;
        heldBytes = target;
        this.currentBytes = Math.max(0, this.currentBytes + delta);
        if (delta < 0) {
          this.drainWaiters();
        }
      },
      release: (): void => {
        if (released) {
          return;
        }
        released = true;
        this.currentBytes = Math.max(0, this.currentBytes - heldBytes);
        heldBytes = 0;
        this.drainWaiters();
      },
    };
  }

  private drainWaiters(): void {
    while (this.waiters.length > 0) {
      const head: BudgetWaiter = this.waiters[0]!;
      if (!this.canAdmit(head.bytes)) {
        break;
      }
      this.waiters.shift();
      if (head.timer) {
        clearTimeout(head.timer);
        head.timer = null;
      }
      this.currentBytes += head.bytes;
      head.resolve(this.createLease(head.bytes));
    }
  }
}

export function estimateInitialDecodeBytes(
  jobData: Pick<
    TelemetryIngestJobData,
    | "ingestBytes"
    | "ingestionBudgetCharge"
    | "bodyEncoding"
    | "stagedBodyBytes"
    | "decodeSizeHint"
    | "bodyFormat"
  >,
): number {
  /*
   * A staged syslog, Fluent, security events or Kubernetes cost body
   * (#12279): its size once inflated, known exactly when it was staged. It
   * may pass the OTLP ceiling - JSON past it is stored as it is - so it is
   * held to what it is.
   */
  if (
    typeof jobData.stagedBodyBytes === "number" &&
    Number.isFinite(jobData.stagedBodyBytes) &&
    jobData.stagedBodyBytes > 0
  ) {
    return Math.floor(jobData.stagedBodyBytes);
  }

  /*
   * The size the body declared at enqueue (#12284): its own length when it
   * is not coded, gzip's ISIZE or a zstd frame's content size - in place of
   * the 64 MiB ceiling every gzipped OTLP/HTTP export used to reserve. A
   * coded body that declared less than it holds inflates no further than
   * it said (getDeclaredDecodeLimit), and is read again under the ceiling.
   * It comes before ingestBytes, which is the size a budget counts: for a
   * compatible endpoint's job, the request it came from, not the OTLP JSON
   * the worker decodes.
   */
  const declaredBytes: number | undefined = jobData.decodeSizeHint;
  if (
    typeof declaredBytes === "number" &&
    Number.isFinite(declaredBytes) &&
    declaredBytes >= 0
  ) {
    const decodedBytesPerBodyByte: number =
      jobData.bodyFormat === OtelPayloadFormat.Protobuf
        ? PROTOBUF_DECODED_BYTES_PER_BODY_BYTE
        : 1;

    return Math.min(
      Math.floor(declaredBytes) * decodedBytesPerBodyByte,
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );
  }

  if (
    typeof jobData.ingestBytes === "number" &&
    Number.isFinite(jobData.ingestBytes) &&
    jobData.ingestBytes > 0
  ) {
    return Math.min(
      Math.floor(jobData.ingestBytes),
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );
  }

  const counted: number | undefined =
    jobData.ingestionBudgetCharge?.countedBytes;
  if (typeof counted === "number" && Number.isFinite(counted) && counted > 0) {
    return Math.min(Math.floor(counted), MAX_DECOMPRESSED_OTLP_BODY_BYTES);
  }

  if (jobData.bodyEncoding && jobData.bodyEncoding !== "none") {
    return DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES;
  }

  return DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES;
}

/*
 * How far a coded body may inflate on its first read: the size it declared
 * (decodeSizeHint), which its lease was sized from (#12284). A body that
 * would pass it is not what it said - a gzip body of several members
 * declares only its last, a zstd body of several frames only its first,
 * and a hostile one whatever it likes - and is stopped there, so its lease
 * stays true, then read again under the ceiling (ProcessTelemetry).
 * undefined when the body is not coded, declared nothing, or declared the
 * ceiling or more: the ceiling applies, as it always did.
 */
export function getDeclaredDecodeLimit(
  jobData: Pick<TelemetryIngestJobData, "decodeSizeHint" | "bodyEncoding">,
): number | undefined {
  if (jobData.bodyEncoding !== "gzip" && jobData.bodyEncoding !== "zstd") {
    return undefined;
  }

  const declaredBytes: number | undefined = jobData.decodeSizeHint;
  if (
    typeof declaredBytes !== "number" ||
    !Number.isFinite(declaredBytes) ||
    declaredBytes < 0
  ) {
    return undefined;
  }

  // zlib takes no cap under 1 byte; an empty body inflates to nothing.
  const limit: number = Math.max(1, Math.floor(declaredBytes));

  return limit < MAX_DECOMPRESSED_OTLP_BODY_BYTES ? limit : undefined;
}

/*
 * Fast bounded-depth sampled byte estimator for a decoded OTLP JSON object
 * when `decodeFromQueue` was used instead of `decodeFromQueueMeasured`.
 * Depth 12 reaches through resource* -> [] -> scope* -> [] -> records/spans ->
 * [] -> attributes -> [] -> value -> stringValue without calling JSON.stringify().
 */
const MAX_ESTIMATE_DEPTH: number = 12;
const MAX_ARRAY_SAMPLE_ITEMS: number = 32;

function estimateValueBytes(value: unknown, depth: number): number {
  if (value === null || value === undefined) {
    return 4;
  }

  const valueType: string = typeof value;
  if (valueType === "string") {
    return (value as string).length + 2;
  }
  if (valueType === "number") {
    return 12;
  }
  if (valueType === "boolean") {
    return 5;
  }
  if (valueType !== "object") {
    return 8;
  }

  if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
    return value.byteLength;
  }

  if (depth >= MAX_ESTIMATE_DEPTH) {
    return 64;
  }

  if (Array.isArray(value)) {
    const len: number = value.length;
    if (len === 0) {
      return 2;
    }
    const sampleCount: number =
      len > MAX_ARRAY_SAMPLE_ITEMS ? MAX_ARRAY_SAMPLE_ITEMS : len;
    let sum: number = 0;
    for (let i: number = 0; i < sampleCount; i++) {
      sum += estimateValueBytes(value[i], depth + 1) + 1;
    }
    return sampleCount < len
      ? Math.ceil((sum * len) / sampleCount) + 2
      : sum + 2;
  }

  let total: number = 2;
  const record: Record<string, unknown> = value as Record<string, unknown>;
  for (const key in record) {
    if (Object.prototype.hasOwnProperty.call(record, key)) {
      total += key.length + 4 + estimateValueBytes(record[key], depth + 1);
    }
  }
  return total;
}

export function estimateDecodedPayloadBytes(body: unknown): number {
  const estimated: number = estimateValueBytes(body, 0);
  if (!Number.isFinite(estimated) || estimated <= 0) {
    return 1;
  }
  return Math.min(Math.floor(estimated), MAX_DECOMPRESSED_OTLP_BODY_BYTES);
}

export const defaultDecodeByteBudget: TelemetryDecodeByteBudget =
  new TelemetryDecodeByteBudget(readTelemetryDecodeMaxInflightBytesFromEnv());

export default defaultDecodeByteBudget;
