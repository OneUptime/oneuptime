import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import { performance } from "perf_hooks";
import MetricsQueueService from "../Services/Queue/MetricsQueueService";
import { MQTT_BATCH_MAX_PENDING_MIB, MQTT_BATCH_MAX_WAIT_MS } from "../Config";

/*
 * MQTT PUBLISHES, QUEUED A BATCH AT A TIME (#12280).
 *
 * A device publishes a reading of a few metrics at a time, and a fleet of
 * them publishes thousands a second. Each publish was its own metrics job:
 * a body stored and a job added in Valkey, then taken, read, deleted and
 * finished, and a worker's whole per-job cost (its decode budget, the
 * project's pipeline rules, resource resolution, a fan-in submission and
 * its wait) for a handful of datapoints. The project's metrics backlog
 * grew with how many devices it has rather than with what they send, and
 * TelemetryIngestShedding, which counts it in jobs, refused the project's
 * metrics from every surface at 10,000 of them.
 *
 * So a project's publishes are held together, as Pub/Sub's pushes are
 * (PubSubLogBatcher), and queued as one metrics job:
 *
 *   - once no publish has joined the batch for MQTT_BATCH_QUIET_MS: a
 *     device that waits for each PUBACK before its next publish, alone in
 *     its project, is held 2 ms, not the whole wait;
 *   - once its first publish has waited maxWaitMs (MQTT_BATCH_MAX_WAIT_MS,
 *     20 ms): a busy project's publishes are a job each 20 ms, whatever
 *     the number of its devices;
 *   - at once, when it holds MQTT_BATCH_MAX_PUBLISHES publishes or
 *     MQTT_BATCH_MAX_BYTES of OTLP JSON. A publish that would take it past
 *     that starts the next one.
 *
 * Each publish's resourceMetrics entry is serialized once, as it joins
 * (it was serialized once, as its own job's body, before), and the job's
 * body is the entries side by side in one envelope: byte for byte the
 * JSON.stringify of { resourceMetrics: [every entry, in order] }, decoded
 * by the worker as any OTLP/JSON export is. One project's publishes only:
 * two projects never share a job.
 *
 * Every publish is answered only once the job that holds it is queued -
 * resolved, or rejected with the queue's own error (a TelemetryIngestShedError
 * included) - so a QoS 1 publish is acknowledged only once it is queued,
 * and one whose job could not be queued is not, and its device sends it
 * again, as before. A QoS 0 publish waits too: aedes reads a client's next
 * packets only once its last ones are answered, which is the only thing
 * that slows a device sending faster than its publishes are queued.
 *
 * While maxPendingBytes of publishes wait or are being queued in this
 * process, a publish is refused at once (MqttBatchFull): what waits here
 * never grows past that, whatever the queue's speed.
 */

export const MQTT_METRICS_PATH: string = "/mqtt/v1/metrics";

export const MQTT_BATCH_MAX_PUBLISHES: number = 500;
export const MQTT_BATCH_MAX_BYTES: number = 4 * 1024 * 1024;
export const MQTT_BATCH_QUIET_MS: number = 2;

/*
 * What a waiting publish holds besides its JSON and its packet: its
 * promise, its callbacks, its place in a batch and its handler's frame.
 */
export const MQTT_PUBLISH_OVERHEAD_BYTES: number = 1024;

const ENVELOPE_START: string = '{"resourceMetrics":[';
const ENVELOPE_END: string = "]}";

export class MqttBatchFull extends Error {}

interface Waiter {
  resolve: () => void;
  reject: (error: Error) => void;
}

interface Batch {
  projectId: ObjectID;
  // Each publish's resourceMetrics entry, as JSON, in the order they came.
  entries: Array<string>;
  // The envelope's size in UTF-8 bytes, as it would be queued now.
  bytes: number;
  // What its publishes hold while they wait (pendingBytes).
  heldBytes: number;
  waiters: Array<Waiter>;
  openedAt: number;
  lastJoinedAt: number;
  timer: ReturnType<typeof setTimeout> | null;
}

export default class MqttMetricsBatcher {
  /*
   * What queues one batch for a project: a metrics ingest job, exactly as
   * an OTLP/JSON export over HTTP is, so drop filters, pipeline rules,
   * retention, budgets and billing apply to it as to any other metrics.
   */
  public static queue: (data: {
    projectId: ObjectID;
    body: Buffer;
    publishes: number;
  }) => Promise<void> = async (data: {
    projectId: ObjectID;
    body: Buffer;
    publishes: number;
  }): Promise<void> => {
    const job: Partial<TelemetryRequest> = {
      body: data.body,
      headers: { "content-type": "application/json" },
      projectId: data.projectId,
      productType: ProductType.Metrics,
      path: MQTT_METRICS_PATH,
      url: MQTT_METRICS_PATH,
    };

    await MetricsQueueService.addMetricIngestJob(job as TelemetryRequest);
  };

  public static maxWaitMs: number = MQTT_BATCH_MAX_WAIT_MS;
  public static quietMs: number = MQTT_BATCH_QUIET_MS;
  public static maxPendingBytes: number =
    MQTT_BATCH_MAX_PENDING_MIB * 1024 * 1024;

  private static batches: Map<string, Batch> = new Map();
  // What every publish waiting or being queued in this process holds.
  private static pendingBytes: number = 0;
  private static queueing: Set<Promise<void>> = new Set();

  // Tests only.
  public static reset(): void {
    for (const batch of MqttMetricsBatcher.batches.values()) {
      if (batch.timer) {
        clearTimeout(batch.timer);
      }
    }

    MqttMetricsBatcher.batches = new Map();
    MqttMetricsBatcher.pendingBytes = 0;
    MqttMetricsBatcher.queueing = new Set();
    MqttMetricsBatcher.maxWaitMs = MQTT_BATCH_MAX_WAIT_MS;
    MqttMetricsBatcher.quietMs = MQTT_BATCH_QUIET_MS;
    MqttMetricsBatcher.maxPendingBytes =
      MQTT_BATCH_MAX_PENDING_MIB * 1024 * 1024;
  }

  // What waits or is being queued in this process: tests and the limit.
  public static getPendingBytes(): number {
    return MqttMetricsBatcher.pendingBytes;
  }

  // Publishes of a project waiting in its open batch: tests.
  public static getWaitingPublishes(projectId: ObjectID): number {
    return (
      MqttMetricsBatcher.batches.get(projectId.toString())?.entries.length || 0
    );
  }

  /*
   * One publish, queued with its project's others: resolves once the job
   * that holds it is queued, rejects when it could not be.
   *
   * resourceMetricsJson is the publish's resourceMetrics entry as JSON
   * (buildOtlpResourceMetrics); packetBytes what else it holds while it
   * waits - its packet's payload, which aedes keeps until it is answered.
   */
  public static async add(data: {
    projectId: ObjectID;
    resourceMetricsJson: string;
    packetBytes: number;
  }): Promise<void> {
    const key: string = data.projectId.toString();
    const entryBytes: number = Buffer.byteLength(
      data.resourceMetricsJson,
      "utf8",
    );
    const heldBytes: number =
      entryBytes + Math.max(0, data.packetBytes) + MQTT_PUBLISH_OVERHEAD_BYTES;

    /*
     * Past the bound - unless nothing waits at all, so a publish larger
     * than the bound on its own is still taken.
     */
    if (
      MqttMetricsBatcher.pendingBytes > 0 &&
      MqttMetricsBatcher.pendingBytes + heldBytes >
        MqttMetricsBatcher.maxPendingBytes
    ) {
      throw new MqttBatchFull(
        "MQTT: publish refused - too many publishes wait to be queued on this server.",
      );
    }

    let batch: Batch | undefined = MqttMetricsBatcher.batches.get(key);

    // One that would take its batch past its size starts the next one.
    if (
      batch &&
      batch.entries.length > 0 &&
      batch.bytes + 1 + entryBytes > MQTT_BATCH_MAX_BYTES
    ) {
      MqttMetricsBatcher.flush(key, batch);
      batch = undefined;
    }

    if (!batch) {
      batch = MqttMetricsBatcher.open(key, data.projectId);
    }

    const joined: Batch = batch;

    const waiting: Promise<void> = new Promise<void>(
      (resolve: () => void, reject: (error: Error) => void) => {
        joined.waiters.push({ resolve, reject });
      },
    );

    joined.bytes += (joined.entries.length > 0 ? 1 : 0) + entryBytes;
    joined.entries.push(data.resourceMetricsJson);
    joined.heldBytes += heldBytes;
    joined.lastJoinedAt = performance.now();
    MqttMetricsBatcher.pendingBytes += heldBytes;

    if (
      joined.entries.length >= MQTT_BATCH_MAX_PUBLISHES ||
      joined.bytes >= MQTT_BATCH_MAX_BYTES
    ) {
      MqttMetricsBatcher.flush(key, joined);
    }

    return await waiting;
  }

  /*
   * Queue every open batch now, and wait for every batch being queued:
   * the broker's shutdown, so no publish waits on a server that stops.
   */
  public static async flushAll(): Promise<void> {
    for (const [key, batch] of Array.from(
      MqttMetricsBatcher.batches.entries(),
    )) {
      MqttMetricsBatcher.flush(key, batch);
    }

    await Promise.allSettled(Array.from(MqttMetricsBatcher.queueing));
  }

  private static open(key: string, projectId: ObjectID): Batch {
    const now: number = performance.now();

    const batch: Batch = {
      projectId: projectId,
      entries: [],
      bytes: ENVELOPE_START.length + ENVELOPE_END.length,
      heldBytes: 0,
      waiters: [],
      openedAt: now,
      lastJoinedAt: now,
      timer: null,
    };

    MqttMetricsBatcher.batches.set(key, batch);
    MqttMetricsBatcher.wake(
      key,
      batch,
      Math.min(MqttMetricsBatcher.quietMs, MqttMetricsBatcher.maxWaitMs),
    );

    return batch;
  }

  private static wake(key: string, batch: Batch, afterMs: number): void {
    batch.timer = setTimeout(
      () => {
        batch.timer = null;
        MqttMetricsBatcher.onWake(key, batch);
      },
      Math.max(0, Math.ceil(afterMs)),
    );
  }

  // Queued once quiet, or once it has waited its longest; else woken again.
  private static onWake(key: string, batch: Batch): void {
    if (MqttMetricsBatcher.batches.get(key) !== batch) {
      return;
    }

    const now: number = performance.now();
    const untilLongest: number =
      MqttMetricsBatcher.maxWaitMs - (now - batch.openedAt);
    const untilQuiet: number =
      MqttMetricsBatcher.quietMs - (now - batch.lastJoinedAt);
    const untilDue: number = Math.min(untilLongest, untilQuiet);

    if (untilDue <= 0) {
      MqttMetricsBatcher.flush(key, batch);
      return;
    }

    /*
     * A timer fires on the millisecond, and may fire a little early: what
     * is left is waited out to the next one, never rounded down to due, or
     * a batch would be queued while its publishes are still coming.
     */
    MqttMetricsBatcher.wake(key, batch, Math.max(1, untilDue));
  }

  private static flush(key: string, batch: Batch): void {
    // A batch is queued once: woken, full, or at shutdown.
    if (MqttMetricsBatcher.batches.get(key) !== batch) {
      return;
    }

    MqttMetricsBatcher.batches.delete(key);

    if (batch.timer) {
      clearTimeout(batch.timer);
      batch.timer = null;
    }

    const body: Buffer = Buffer.from(
      ENVELOPE_START + batch.entries.join(",") + ENVELOPE_END,
      "utf8",
    );
    const publishes: number = batch.entries.length;
    batch.entries = [];

    const queueing: Promise<void> = (async (): Promise<void> => {
      let failure: Error | null = null;

      try {
        await MqttMetricsBatcher.queue({
          projectId: batch.projectId,
          body: body,
          publishes: publishes,
        });
      } catch (error) {
        failure = error instanceof Error ? error : new Error(String(error));
      }

      MqttMetricsBatcher.pendingBytes = Math.max(
        0,
        MqttMetricsBatcher.pendingBytes - batch.heldBytes,
      );

      for (const waiter of batch.waiters) {
        if (failure) {
          waiter.reject(failure);
        } else {
          waiter.resolve();
        }
      }
    })();

    MqttMetricsBatcher.queueing.add(queueing);

    void queueing.finally(() => {
      MqttMetricsBatcher.queueing.delete(queueing);
    });
  }
}
