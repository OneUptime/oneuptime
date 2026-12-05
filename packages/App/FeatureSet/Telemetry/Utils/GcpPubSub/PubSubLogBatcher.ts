import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { CLOUD_STREAM_PUBSUB_LOGS_PATH } from "Common/Types/CloudConnection/CloudStream";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import LogsQueueService from "../../Services/Queue/LogsQueueService";
import { PUBSUB_BATCH_MAX_PENDING_MIB } from "../../Config";

/*
 * PUB/SUB'S PUSHES, QUEUED A BATCH AT A TIME.
 *
 * A push subscription sends one log entry a request: a busy project's
 * logs are hundreds of requests a second. Each would be a queued job of
 * one log line - and each job reads its project's pipelines, drop filters
 * and scrub rules again - so the pushes of one project are held for at
 * most PUBSUB_BATCH_MAX_WAIT_MS, or until PUBSUB_BATCH_MAX_RECORDS of them
 * wait or they hold PUBSUB_BATCH_MAX_BYTES of OTLP JSON, and queued as one
 * job. A push that would take its batch past that size starts the next
 * one. Every push is answered only once the job that holds it is queued -
 * taken, or refused for Pub/Sub to push again - so nothing is acknowledged
 * that was not queued.
 *
 * Each push's resourceLogs entry is serialized once, as it joins, and the
 * job's body is the entries side by side in one envelope: byte for byte
 * the JSON.stringify of { resourceLogs: [every entry, in order] } the
 * queue wrote from the batch before, decoded by the worker as any
 * OTLP/JSON export is. One project's pushes only: two projects never share
 * a job.
 *
 * What waits in this process is bounded twice, and a push past either
 * bound is refused at once (PubSubBatchFull): Pub/Sub backs off and pushes
 * it again.
 *
 *   - While a project's pushes waiting or being queued hold
 *     PUBSUB_BATCH_MAX_PENDING records - the queue is slower than the
 *     pushes - its next push is refused.
 *   - While maxPendingBytes of every project's pushes wait or are being
 *     queued (PUBSUB_BATCH_MAX_PENDING_MIB), any push is refused (#12516):
 *     a push may carry up to CLOUD_STREAM_PUBSUB_MAX_MESSAGE_BYTES, so the
 *     records alone bound nothing in bytes, and they bound each project,
 *     not the process. A push larger than the bound on its own is still
 *     taken when nothing else waits.
 */

export const PUBSUB_BATCH_MAX_RECORDS: number = 500;
export const PUBSUB_BATCH_MAX_BYTES: number = 4 * 1024 * 1024;
export const PUBSUB_BATCH_MAX_WAIT_MS: number = 200;
export const PUBSUB_BATCH_MAX_PENDING: number = 20_000;

/*
 * What a waiting push holds besides its JSON: its promise, its callbacks,
 * its place in a batch and its handler's frame.
 */
export const PUBSUB_PUSH_OVERHEAD_BYTES: number = 1024;

const ENVELOPE_START: string = '{"resourceLogs":[';
const ENVELOPE_END: string = "]}";

export class PubSubBatchFull extends Error {}

interface Waiter {
  resolve: () => void;
  reject: (error: Error) => void;
}

interface Batch {
  projectId: ObjectID;
  // Each push's resourceLogs entry, as JSON, in the order they came.
  entries: Array<string>;
  // The envelope's size in UTF-8 bytes, as it would be queued now.
  bytes: number;
  // What its pushes hold while they wait (pendingBytes).
  heldBytes: number;
  records: number;
  waiters: Array<Waiter>;
  timer: ReturnType<typeof setTimeout> | null;
}

export default class PubSubLogBatcher {
  /*
   * What queues one batch for a project: a logs ingest job, exactly as an
   * OTLP/JSON export over HTTP is, so drop filters, scrub rules, pipelines,
   * retention and billing apply to it as to any other logs.
   */
  public static queue: (data: {
    projectId: ObjectID;
    body: Buffer;
    records: number;
  }) => Promise<void> = async (data: {
    projectId: ObjectID;
    body: Buffer;
    records: number;
  }): Promise<void> => {
    const job: Partial<TelemetryRequest> = {
      body: data.body,
      headers: { "content-type": "application/json" },
      projectId: data.projectId,
      productType: ProductType.Logs,
      path: CLOUD_STREAM_PUBSUB_LOGS_PATH,
      url: CLOUD_STREAM_PUBSUB_LOGS_PATH,
    };

    await LogsQueueService.addLogIngestJob(job as TelemetryRequest);
  };

  public static maxWaitMs: number = PUBSUB_BATCH_MAX_WAIT_MS;
  public static maxPendingBytes: number =
    PUBSUB_BATCH_MAX_PENDING_MIB * 1024 * 1024;

  private static batches: Map<string, Batch> = new Map();
  // Records of each project in batches being queued now.
  private static inFlight: Map<string, number> = new Map();
  // What every push waiting or being queued in this process holds.
  private static pendingBytes: number = 0;

  public static reset(): void {
    for (const batch of PubSubLogBatcher.batches.values()) {
      if (batch.timer) {
        clearTimeout(batch.timer);
      }
    }

    PubSubLogBatcher.batches = new Map();
    PubSubLogBatcher.inFlight = new Map();
    PubSubLogBatcher.pendingBytes = 0;
    PubSubLogBatcher.maxWaitMs = PUBSUB_BATCH_MAX_WAIT_MS;
    PubSubLogBatcher.maxPendingBytes =
      PUBSUB_BATCH_MAX_PENDING_MIB * 1024 * 1024;
  }

  // Records of a project waiting or being queued: tests and the limit.
  public static getPending(projectId: ObjectID): number {
    const key: string = projectId.toString();

    return (
      (PubSubLogBatcher.batches.get(key)?.records || 0) +
      (PubSubLogBatcher.inFlight.get(key) || 0)
    );
  }

  // What every project's pushes waiting or being queued hold: tests and the limit.
  public static getPendingBytes(): number {
    return PubSubLogBatcher.pendingBytes;
  }

  /*
   * One push's resource, queued with the project's others: resolves once
   * the job that holds it is queued, rejects when it could not be.
   */
  public static async add(data: {
    projectId: ObjectID;
    resource: JSONObject;
    records: number;
  }): Promise<void> {
    const key: string = data.projectId.toString();

    if (
      PubSubLogBatcher.getPending(data.projectId) + data.records >
      PUBSUB_BATCH_MAX_PENDING
    ) {
      throw new PubSubBatchFull(
        "Too many of this project's pushes wait to be queued.",
      );
    }

    const entry: string = JSON.stringify(data.resource);
    const entryBytes: number = Buffer.byteLength(entry, "utf8");
    const heldBytes: number = entryBytes + PUBSUB_PUSH_OVERHEAD_BYTES;

    /*
     * Past the bound - unless nothing waits at all, so a push larger than
     * the bound on its own is still taken.
     */
    if (
      PubSubLogBatcher.pendingBytes > 0 &&
      PubSubLogBatcher.pendingBytes + heldBytes >
        PubSubLogBatcher.maxPendingBytes
    ) {
      throw new PubSubBatchFull(
        "Too many pushes wait to be queued on this server.",
      );
    }

    let batch: Batch | undefined = PubSubLogBatcher.batches.get(key);

    // One that would take its batch past its size starts the next one.
    if (
      batch &&
      batch.entries.length > 0 &&
      batch.bytes + 1 + entryBytes > PUBSUB_BATCH_MAX_BYTES
    ) {
      PubSubLogBatcher.flush(key, batch);
      batch = undefined;
    }

    if (!batch) {
      batch = PubSubLogBatcher.open(key, data.projectId);
    }

    const joined: Batch = batch;

    const waiting: Promise<void> = new Promise<void>(
      (resolve: () => void, reject: (error: Error) => void) => {
        joined.waiters.push({ resolve, reject });
      },
    );

    joined.bytes += (joined.entries.length > 0 ? 1 : 0) + entryBytes;
    joined.entries.push(entry);
    joined.heldBytes += heldBytes;
    joined.records += data.records;
    PubSubLogBatcher.pendingBytes += heldBytes;

    if (
      joined.records >= PUBSUB_BATCH_MAX_RECORDS ||
      joined.bytes >= PUBSUB_BATCH_MAX_BYTES
    ) {
      PubSubLogBatcher.flush(key, joined);
    }

    return await waiting;
  }

  private static open(key: string, projectId: ObjectID): Batch {
    const batch: Batch = {
      projectId: projectId,
      entries: [],
      bytes: ENVELOPE_START.length + ENVELOPE_END.length,
      heldBytes: 0,
      records: 0,
      waiters: [],
      timer: null,
    };

    PubSubLogBatcher.batches.set(key, batch);

    batch.timer = setTimeout(() => {
      PubSubLogBatcher.flush(key, batch);
    }, PubSubLogBatcher.maxWaitMs);

    return batch;
  }

  private static flush(key: string, batch: Batch): void {
    // A batch is flushed once: by its timer, when it is full, or when the next push would overfill it.
    if (PubSubLogBatcher.batches.get(key) !== batch) {
      return;
    }

    PubSubLogBatcher.batches.delete(key);

    if (batch.timer) {
      clearTimeout(batch.timer);
      batch.timer = null;
    }

    PubSubLogBatcher.inFlight.set(
      key,
      (PubSubLogBatcher.inFlight.get(key) || 0) + batch.records,
    );

    const body: Buffer = Buffer.from(
      ENVELOPE_START + batch.entries.join(",") + ENVELOPE_END,
      "utf8",
    );
    batch.entries = [];

    const settle: () => void = (): void => {
      const left: number =
        (PubSubLogBatcher.inFlight.get(key) || 0) - batch.records;

      if (left > 0) {
        PubSubLogBatcher.inFlight.set(key, left);
      } else {
        PubSubLogBatcher.inFlight.delete(key);
      }

      PubSubLogBatcher.pendingBytes = Math.max(
        0,
        PubSubLogBatcher.pendingBytes - batch.heldBytes,
      );
    };

    PubSubLogBatcher.queue({
      projectId: batch.projectId,
      body: body,
      records: batch.records,
    })
      .then(() => {
        settle();

        for (const waiter of batch.waiters) {
          waiter.resolve();
        }
      })
      .catch((error: unknown) => {
        settle();

        const failure: Error =
          error instanceof Error ? error : new Error(String(error));

        for (const waiter of batch.waiters) {
          waiter.reject(failure);
        }
      });
  }
}
