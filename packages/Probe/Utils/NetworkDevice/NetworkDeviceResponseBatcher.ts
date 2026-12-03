import {
  PROBE_INGEST_URL,
  PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE,
  PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS,
  PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE,
} from "../../Config";
import ProbeAPIRequest from "../ProbeAPIRequest";
import ProbeUploadBody from "../ProbeUploadBody";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import RetryAfter from "Common/Utils/RetryAfter";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";

/*
 * Keep each batched network-device poll payload comfortably below Nginx's
 * 50 MiB limit and common reverse-proxy defaults (4-10 MiB), and avoid
 * oversized JSON bodies that could stall the App event loop when large
 * switches return hundreds of interfaces and transceiver tables (#11922).
 */
export const DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES: number = 4 * 1024 * 1024;
export const DEFAULT_MAX_NETWORK_DEVICE_BATCH_SIZE: number = 100;
export const DEFAULT_MAX_RETRIES: number = 3;
export const DEFAULT_BASE_RETRY_DELAY_MS: number = 250;
export const DEFAULT_MAX_RETRY_DELAY_MS: number = 10_000;
export const DEFAULT_BATCH_FALLBACK_TTL_MS: number = 5 * 60 * 1000;
export const DEFAULT_FALLBACK_CONCURRENCY: number = 10;
export const DEFAULT_MAX_CONCURRENT_FLUSHES: number = 4;

export interface NetworkDevicePollReport {
  networkDeviceId: string;
  isOnline: boolean;
  pollMode: string;
  pingResponse: JSONObject;
  snmpResponse?: JSONObject | undefined;
  monitoredAt: string;
}

export interface NetworkDeviceResponseBatcherOptions {
  batchSize?: number;
  flushIntervalMs?: number;
  maxQueueSize?: number;
  maxBatchBytes?: number;
  maxRetries?: number;
  baseRetryDelayMs?: number;
  maxRetryDelayMs?: number;
  batchFallbackTtlMs?: number;
  fallbackConcurrency?: number;
  maxConcurrentFlushes?: number;
  random?: () => number;
  now?: () => number;
}

export interface EnqueueNetworkDevicePollInput {
  report: NetworkDevicePollReport;
}

interface QueuedNetworkDevicePoll {
  report: NetworkDevicePollReport;
  estimatedBytes: number;
  resolve: () => void;
  reject: (err: Error) => void;
}

const MAX_SIZE_ESTIMATE_DEPTH: number = 12;

function estimateSerializedBytes(
  value: unknown,
  limit: number,
  depth: number = 0,
): number {
  if (value === null || value === undefined) {
    return 4;
  }

  if (typeof value === "string") {
    return value.length + 2;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return 8;
  }

  if (value instanceof Date) {
    return 26;
  }

  if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
    return Math.ceil(value.byteLength * 1.34);
  }

  if (depth >= MAX_SIZE_ESTIMATE_DEPTH || typeof value !== "object") {
    return 16;
  }

  if (Array.isArray(value)) {
    let total: number = 2;

    for (const item of value) {
      total += estimateSerializedBytes(item, limit - total, depth + 1) + 1;
      if (total >= limit) {
        return limit;
      }
    }

    return total;
  }

  let total: number = 2;
  const record: Record<string, unknown> = value as Record<string, unknown>;

  for (const key of Object.keys(record)) {
    total +=
      key.length +
      4 +
      estimateSerializedBytes(record[key], limit - total, depth + 1);
    if (total >= limit) {
      return limit;
    }
  }

  return total;
}

function isErrorHttpResponse(
  response: HTTPResponse<JSONObject> | HTTPErrorResponse | undefined | null,
): response is HTTPErrorResponse {
  if (!response) {
    return false;
  }

  if (response instanceof HTTPErrorResponse) {
    return true;
  }

  return typeof response.statusCode === "number" && response.statusCode >= 400;
}

function isRetryableStatusCode(statusCode: number): boolean {
  return (
    statusCode === 408 ||
    statusCode === 429 ||
    statusCode === 503 ||
    statusCode >= 500
  );
}

function describeHttpFailure(
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
): string {
  const detail: string =
    response instanceof HTTPErrorResponse
      ? response.statedMessage || response.message
      : "";

  if (detail) {
    return `HTTP ${response.statusCode}: ${detail}`;
  }

  return `HTTP ${response.statusCode}`;
}

/*
 * Builds a scrubbed report error that NEVER carries the raw Axios/APIException
 * object (which holds probeKey and SNMP walk payloads — see #10875).
 */
function buildReportError(
  item: QueuedNetworkDevicePoll,
  reason: string,
): Error {
  return new Error(
    `Reporting the poll of network device ${item.report.networkDeviceId} to OneUptime failed: ${reason}`,
  );
}

/*
 * Batches network device poll results into
 * POST /probe/network-device/response/ingest-batch (#11922) while preserving
 * per-device await semantics, bounded memory, payload-size splitting, retry
 * with jitter + Retry-After on 429/503, graceful-shutdown draining, and
 * automatic rolling-upgrade fallback to
 * POST /probe/network-device/response/ingest on HTTP 404/405.
 */
export default class NetworkDeviceResponseBatcher {
  private static queue: Array<QueuedNetworkDevicePoll> = [];
  private static queuedBytes: number = 0;
  private static flushTimer: ReturnType<typeof setTimeout> | null = null;
  private static inFlightFlushes: Set<Promise<void>> = new Set<Promise<void>>();
  private static shutdownRegistered: boolean = false;

  private static batchSize: number = PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE;
  private static flushIntervalMs: number =
    PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS;
  private static maxQueueSize: number =
    PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE;
  private static maxBatchBytes: number = DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES;
  private static maxRetries: number = DEFAULT_MAX_RETRIES;
  private static baseRetryDelayMs: number = DEFAULT_BASE_RETRY_DELAY_MS;
  private static maxRetryDelayMs: number = DEFAULT_MAX_RETRY_DELAY_MS;
  private static batchFallbackTtlMs: number = DEFAULT_BATCH_FALLBACK_TTL_MS;
  private static fallbackConcurrency: number = DEFAULT_FALLBACK_CONCURRENCY;
  private static maxConcurrentFlushes: number = DEFAULT_MAX_CONCURRENT_FLUSHES;
  private static randomFn: () => number = (): number => {
    return Math.random();
  };
  private static nowFn: () => number = (): number => {
    return Date.now();
  };

  private static batchUnsupportedUntilMs: number = 0;
  private static batchUnsupportedBaseUrl: string | null = null;
  private static droppedCount: number = 0;

  public static configure(options: NetworkDeviceResponseBatcherOptions): void {
    if (options.batchSize !== undefined) {
      this.batchSize = Math.max(
        1,
        Math.min(DEFAULT_MAX_NETWORK_DEVICE_BATCH_SIZE, options.batchSize),
      );
    }
    if (options.flushIntervalMs !== undefined) {
      this.flushIntervalMs = Math.max(0, options.flushIntervalMs);
    }
    if (options.maxQueueSize !== undefined) {
      this.maxQueueSize = Math.max(1, options.maxQueueSize);
    }
    if (options.maxBatchBytes !== undefined) {
      this.maxBatchBytes = Math.max(1, options.maxBatchBytes);
    }
    if (options.maxRetries !== undefined) {
      this.maxRetries = Math.max(0, options.maxRetries);
    }
    if (options.baseRetryDelayMs !== undefined) {
      this.baseRetryDelayMs = Math.max(0, options.baseRetryDelayMs);
    }
    if (options.maxRetryDelayMs !== undefined) {
      this.maxRetryDelayMs = Math.max(0, options.maxRetryDelayMs);
    }
    if (options.batchFallbackTtlMs !== undefined) {
      this.batchFallbackTtlMs = Math.max(0, options.batchFallbackTtlMs);
    }
    if (options.fallbackConcurrency !== undefined) {
      this.fallbackConcurrency = Math.max(1, options.fallbackConcurrency);
    }
    if (options.maxConcurrentFlushes !== undefined) {
      this.maxConcurrentFlushes = Math.max(1, options.maxConcurrentFlushes);
    }
    if (options.random !== undefined) {
      this.randomFn = options.random;
    }
    if (options.now !== undefined) {
      this.nowFn = options.now;
    }
  }

  public static resetForTesting(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    this.queue = [];
    this.queuedBytes = 0;
    this.inFlightFlushes = new Set<Promise<void>>();
    this.shutdownRegistered = false;
    this.batchSize = PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE;
    this.flushIntervalMs = PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS;
    this.maxQueueSize = PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE;
    this.maxBatchBytes = DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES;
    this.maxRetries = DEFAULT_MAX_RETRIES;
    this.baseRetryDelayMs = DEFAULT_BASE_RETRY_DELAY_MS;
    this.maxRetryDelayMs = DEFAULT_MAX_RETRY_DELAY_MS;
    this.batchFallbackTtlMs = DEFAULT_BATCH_FALLBACK_TTL_MS;
    this.fallbackConcurrency = DEFAULT_FALLBACK_CONCURRENCY;
    this.maxConcurrentFlushes = DEFAULT_MAX_CONCURRENT_FLUSHES;
    this.randomFn = (): number => {
      return Math.random();
    };
    this.nowFn = (): number => {
      return Date.now();
    };
    this.batchUnsupportedUntilMs = 0;
    this.batchUnsupportedBaseUrl = null;
    this.droppedCount = 0;
  }

  public static getPendingCount(): number {
    return this.queue.length;
  }

  public static getDroppedCount(): number {
    return this.droppedCount;
  }

  public static isBatchFallbackActive(): boolean {
    const baseUrl: string = PROBE_INGEST_URL.toString();

    return (
      this.batchUnsupportedBaseUrl === baseUrl &&
      this.nowFn() < this.batchUnsupportedUntilMs
    );
  }

  private static ensureShutdownRegistered(): void {
    if (this.shutdownRegistered) {
      return;
    }

    this.shutdownRegistered = true;
    if (
      typeof AppMetrics.registerProbeNetworkDeviceIngestQueueGauge ===
      "function"
    ) {
      try {
        AppMetrics.registerProbeNetworkDeviceIngestQueueGauge(() => {
          return {
            pending: this.queue.length,
            queuedBytes: this.queuedBytes,
          };
        });
      } catch {
        // Ignore metrics registration errors.
      }
    }
    GracefulShutdown.registerHandler(
      "NetworkDeviceResponseBatcher",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        await NetworkDeviceResponseBatcher.flush();
      },
    );
  }

  private static recordDropped(
    count: number,
    reason: "queue_full" | "delivery_failed",
  ): void {
    if (count <= 0) {
      return;
    }

    this.droppedCount += count;

    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled() ||
      typeof AppMetrics.getProbeNetworkDeviceIngestDroppedCounter !== "function"
    ) {
      return;
    }

    try {
      AppMetrics.getProbeNetworkDeviceIngestDroppedCounter().add(count, {
        reason,
      });
    } catch {
      // Ignore metrics errors.
    }
  }

  private static recordBatchDelivery(data: {
    outcome: "success" | "fallback" | "error";
    batchLength: number;
    totalBytes: number;
    durationMs: number;
  }): void {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled()
    ) {
      return;
    }

    try {
      const attrs: Record<string, string> = {
        outcome: data.outcome,
      };

      if (
        typeof AppMetrics.getProbeNetworkDeviceIngestBatchCounter === "function"
      ) {
        AppMetrics.getProbeNetworkDeviceIngestBatchCounter().add(1, attrs);
      }

      if (
        typeof AppMetrics.getProbeNetworkDeviceIngestBatchDuration ===
        "function"
      ) {
        AppMetrics.getProbeNetworkDeviceIngestBatchDuration().record(
          data.durationMs,
          attrs,
        );
      }

      if (
        typeof AppMetrics.getProbeNetworkDeviceIngestBatchSize === "function"
      ) {
        AppMetrics.getProbeNetworkDeviceIngestBatchSize().record(
          data.batchLength,
          attrs,
        );
      }

      if (
        data.totalBytes > 0 &&
        typeof AppMetrics.getProbeNetworkDeviceIngestBatchBytesCounter ===
          "function"
      ) {
        AppMetrics.getProbeNetworkDeviceIngestBatchBytesCounter().add(
          data.totalBytes,
          attrs,
        );
      }
    } catch {
      // Ignore metrics errors.
    }
  }

  public static enqueue(data: EnqueueNetworkDevicePollInput): Promise<void> {
    this.ensureShutdownRegistered();

    if (this.queue.length >= this.maxQueueSize) {
      this.recordDropped(1, "queue_full");
      logger.warn(
        `NetworkDeviceResponseBatcher queue is full (${this.queue.length}/${this.maxQueueSize}); rejecting report for device ${data.report.networkDeviceId} so probe memory stays bounded.`,
      );

      return Promise.reject(
        new Error(
          `Reporting the poll of network device ${data.report.networkDeviceId} to OneUptime failed: Network device poll ingest buffer is full (${this.maxQueueSize} pending reports)`,
        ),
      );
    }

    const estimatedBytes: number = estimateSerializedBytes(
      data.report,
      this.maxBatchBytes,
    );

    return new Promise<void>(
      (resolve: () => void, reject: (err: Error) => void): void => {
        this.queue.push({
          report: data.report,
          estimatedBytes,
          resolve,
          reject,
        });
        this.queuedBytes += estimatedBytes;

        if (
          this.flushIntervalMs === 0 ||
          this.queue.length >= this.batchSize ||
          this.queuedBytes >= this.maxBatchBytes
        ) {
          this.clearFlushTimer();
          this.scheduleDrain();
        } else {
          this.ensureFlushTimer();
        }
      },
    );
  }

  public static async flush(): Promise<void> {
    this.clearFlushTimer();

    while (this.queue.length > 0 || this.inFlightFlushes.size > 0) {
      if (this.queue.length > 0) {
        this.scheduleDrain();
      }

      if (this.inFlightFlushes.size > 0) {
        await Promise.all(Array.from(this.inFlightFlushes));
      }
    }
  }

  private static clearFlushTimer(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
  }

  private static ensureFlushTimer(): void {
    if (this.flushTimer || this.queue.length === 0) {
      return;
    }

    this.flushTimer = setTimeout(() => {
      this.flushTimer = null;
      this.scheduleDrain();
    }, this.flushIntervalMs);
    this.flushTimer.unref?.();
  }

  private static sliceNextBatch(): Array<QueuedNetworkDevicePoll> {
    if (this.queue.length === 0) {
      return [];
    }

    let takeCount: number = 0;
    let takeBytes: number = 0;

    while (takeCount < this.queue.length && takeCount < this.batchSize) {
      const item: QueuedNetworkDevicePoll = this.queue[takeCount]!;

      if (
        takeCount > 0 &&
        takeBytes + item.estimatedBytes > this.maxBatchBytes
      ) {
        break;
      }

      takeCount++;
      takeBytes += item.estimatedBytes;
    }

    const batch: Array<QueuedNetworkDevicePoll> = this.queue.splice(
      0,
      takeCount,
    );
    this.queuedBytes = Math.max(0, this.queuedBytes - takeBytes);

    return batch;
  }

  private static scheduleDrain(): void {
    while (
      this.queue.length > 0 &&
      this.inFlightFlushes.size < this.maxConcurrentFlushes
    ) {
      const batch: Array<QueuedNetworkDevicePoll> = this.sliceNextBatch();

      if (batch.length === 0) {
        break;
      }

      const flushPromise: Promise<void> = this.deliverBatch(batch).finally(
        () => {
          this.inFlightFlushes.delete(flushPromise);

          if (this.queue.length > 0) {
            if (
              this.flushIntervalMs === 0 ||
              this.queue.length >= this.batchSize ||
              this.queuedBytes >= this.maxBatchBytes
            ) {
              this.clearFlushTimer();
              this.scheduleDrain();
            } else {
              this.ensureFlushTimer();
            }
          }
        },
      );

      this.inFlightFlushes.add(flushPromise);
    }

    if (this.queue.length > 0 && this.inFlightFlushes.size === 0) {
      this.ensureFlushTimer();
    }
  }

  private static computeRetryDelayMs(
    attempt: number,
    retryAfterHeaders?: unknown,
  ): number {
    const jitterFactor: number = 0.75 + this.randomFn() * 0.5;
    const retryAfterMs: number | undefined = retryAfterHeaders
      ? RetryAfter.msFromHeaders(retryAfterHeaders, {
          minMs: 0,
          maxMs: this.maxRetryDelayMs,
        })
      : undefined;

    if (retryAfterMs !== undefined) {
      // Add 0..25% positive jitter so a fleet of probes does not stampede on the same second.
      const extraJitterMs: number = Math.floor(
        retryAfterMs * 0.25 * this.randomFn(),
      );

      return Math.min(this.maxRetryDelayMs, retryAfterMs + extraJitterMs);
    }

    const exponentialMs: number = Math.min(
      this.maxRetryDelayMs,
      this.baseRetryDelayMs * Math.pow(2, attempt),
    );

    return Math.min(
      this.maxRetryDelayMs,
      Math.floor(exponentialMs * jitterFactor),
    );
  }

  private static async deliverBatch(
    batch: Array<QueuedNetworkDevicePoll>,
  ): Promise<void> {
    const startNs: bigint = process.hrtime.bigint();
    const totalBytes: number = batch.reduce(
      (sum: number, item: QueuedNetworkDevicePoll): number => {
        return sum + item.estimatedBytes;
      },
      0,
    );
    const getDurationMs: () => number = (): number => {
      return Number(process.hrtime.bigint() - startNs) / 1e6;
    };

    if (this.isBatchFallbackActive()) {
      await this.deliverItemsIndividually(batch);
      this.recordBatchDelivery({
        outcome: "fallback",
        batchLength: batch.length,
        totalBytes,
        durationMs: getDurationMs(),
      });
      return;
    }

    const baseUrl: string = PROBE_INGEST_URL.toString();
    const batchUrl: URL = URL.fromString(baseUrl).addRoute(
      "/probe/network-device/response/ingest-batch",
    );

    for (let attempt: number = 0; attempt <= this.maxRetries; attempt++) {
      try {
        // gzip-compressed from 8 KB, off the event loop (ProbeUploadBody).
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await ProbeUploadBody.post({
            url: batchUrl,
            body: {
              ...ProbeAPIRequest.getDefaultRequestBody(),
              responses: batch.map(
                (item: QueuedNetworkDevicePoll): NetworkDevicePollReport => {
                  return item.report;
                },
              ) as unknown as JSONObject,
            },
            options: ProbeAPIRequest.getDefaultRequestOptions(batchUrl),
            holds: "network device polls",
          });

        if (!isErrorHttpResponse(response)) {
          this.recordBatchDelivery({
            outcome: "success",
            batchLength: batch.length,
            totalBytes,
            durationMs: getDurationMs(),
          });
          for (const item of batch) {
            item.resolve();
          }
          return;
        }

        if (response.statusCode === 404 || response.statusCode === 405) {
          this.batchUnsupportedBaseUrl = baseUrl;
          this.batchUnsupportedUntilMs = this.nowFn() + this.batchFallbackTtlMs;
          logger.warn(
            `NetworkDeviceResponseBatcher: POST /probe/network-device/response/ingest-batch returned HTTP ${response.statusCode}; falling back to /probe/network-device/response/ingest for ${Math.round(this.batchFallbackTtlMs / 1000)}s for rolling-upgrade compatibility.`,
          );
          await this.deliverItemsIndividually(batch);
          this.recordBatchDelivery({
            outcome: "fallback",
            batchLength: batch.length,
            totalBytes,
            durationMs: getDurationMs(),
          });
          return;
        }

        if (
          (response.statusCode === 400 || response.statusCode === 413) &&
          batch.length > 1
        ) {
          logger.warn(
            response.statusCode === 413
              ? `NetworkDeviceResponseBatcher: batch of ${batch.length} network device polls rejected with HTTP 413 Payload Too Large; splitting and delivering items individually so polls are not dropped.`
              : `NetworkDeviceResponseBatcher: batch of ${batch.length} network device polls rejected with HTTP 400; retrying items individually to isolate any malformed entry.`,
          );
          await this.deliverItemsIndividually(batch);
          this.recordBatchDelivery({
            outcome: "fallback",
            batchLength: batch.length,
            totalBytes,
            durationMs: getDurationMs(),
          });
          return;
        }

        if (
          isRetryableStatusCode(response.statusCode) &&
          attempt < this.maxRetries
        ) {
          const delayMs: number = this.computeRetryDelayMs(
            attempt,
            response.headers,
          );

          if (delayMs > 0) {
            await Sleep.sleep(delayMs);
          }
          continue;
        }

        const reason: string = describeHttpFailure(response);
        this.recordDropped(batch.length, "delivery_failed");
        this.recordBatchDelivery({
          outcome: "error",
          batchLength: batch.length,
          totalBytes,
          durationMs: getDurationMs(),
        });
        for (const item of batch) {
          item.reject(buildReportError(item, reason));
        }
        return;
      } catch (err) {
        if (attempt < this.maxRetries) {
          const delayMs: number = this.computeRetryDelayMs(attempt);

          if (delayMs > 0) {
            await Sleep.sleep(delayMs);
          }
          continue;
        }

        const reason: string = API.getFriendlyErrorMessage(err as Error);
        this.recordDropped(batch.length, "delivery_failed");
        this.recordBatchDelivery({
          outcome: "error",
          batchLength: batch.length,
          totalBytes,
          durationMs: getDurationMs(),
        });
        for (const item of batch) {
          item.reject(buildReportError(item, reason));
        }
        return;
      }
    }
  }

  private static async deliverItemsIndividually(
    batch: Array<QueuedNetworkDevicePoll>,
  ): Promise<void> {
    const singleUrl: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
      "/probe/network-device/response/ingest",
    );
    const workerCount: number = Math.min(
      this.fallbackConcurrency,
      batch.length,
    );
    let nextIndex: number = 0;

    const runWorker: () => Promise<void> = async (): Promise<void> => {
      while (nextIndex < batch.length) {
        const currentIndex: number = nextIndex;
        nextIndex++;
        const item: QueuedNetworkDevicePoll | undefined = batch[currentIndex];

        if (item) {
          await this.deliverSingleItem(singleUrl, item);
        }
      }
    };

    const workers: Array<Promise<void>> = [];

    for (let i: number = 0; i < workerCount; i++) {
      workers.push(runWorker());
    }

    await Promise.all(workers);
  }

  private static async deliverSingleItem(
    singleUrl: URL,
    item: QueuedNetworkDevicePoll,
  ): Promise<void> {
    for (let attempt: number = 0; attempt <= this.maxRetries; attempt++) {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.fetch<JSONObject>({
            method: HTTPMethod.POST,
            url: singleUrl,
            data: {
              ...ProbeAPIRequest.getDefaultRequestBody(),
              ...(item.report as unknown as JSONObject),
            },
            headers: {},
            options: ProbeAPIRequest.getDefaultRequestOptions(singleUrl),
          });

        if (!isErrorHttpResponse(response)) {
          item.resolve();
          return;
        }

        if (
          isRetryableStatusCode(response.statusCode) &&
          attempt < this.maxRetries
        ) {
          const delayMs: number = this.computeRetryDelayMs(
            attempt,
            response.headers,
          );

          if (delayMs > 0) {
            await Sleep.sleep(delayMs);
          }
          continue;
        }

        this.recordDropped(1, "delivery_failed");
        item.reject(buildReportError(item, describeHttpFailure(response)));
        return;
      } catch (err) {
        if (attempt < this.maxRetries) {
          const delayMs: number = this.computeRetryDelayMs(attempt);

          if (delayMs > 0) {
            await Sleep.sleep(delayMs);
          }
          continue;
        }

        this.recordDropped(1, "delivery_failed");
        item.reject(
          buildReportError(item, API.getFriendlyErrorMessage(err as Error)),
        );
        return;
      }
    }
  }
}
