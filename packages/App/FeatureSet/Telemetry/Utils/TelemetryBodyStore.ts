import { ClientType } from "Common/Server/Infrastructure/Redis";
import JobDataRedis from "Common/Server/Infrastructure/JobDataRedis";
import logger from "Common/Server/Utils/Logger";
import { parseIntEnvVar } from "Common/Server/EnvironmentConfig";
import { TELEMETRY_BODY_LIFETIME_SECONDS } from "Common/Types/InstanceHealth/HealthThresholds";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import ObjectID from "Common/Types/ObjectID";
import Sleep from "Common/Types/Sleep";

/*
 * Out-of-band store for raw OTel ingest payloads.
 *
 * The legacy path put `buffer.toString("base64")` into the BullMQ
 * job data, which had three serious costs on the HTTP request
 * thread:
 *
 *   1. base64 encoding is synchronous CPU; a 50 MB payload
 *      burned ~150 ms of unbroken event-loop time per request.
 *   2. base64 inflates the body by ~33 %, so Redis (and BullMQ's
 *      JSON-serialized job state) stored ~67 MB for every 50 MB
 *      ingest.
 *   3. The worker had to base64-decode it back — another CPU
 *      pass on the worker side.
 *
 * This store keeps the body OUT of the BullMQ job payload. We
 * SET the raw `Buffer` against a UUID key directly via ioredis
 * (binary-safe — `client.set(key, Buffer)` keeps bytes as bytes,
 * no string coercion), put only the key into the job data, and
 * the worker reads it via `getBuffer` (readBody, no delete) and
 * reclaims it via `deleteBody` only AFTER the job succeeds (or fails
 * for good) — so a transient-failure retry can re-read the same body.
 * A TTL (DEFAULT_BODY_TTL_SECONDS) reclaims the orphans a crash
 * leaves.
 *
 * Net effect: the HTTP path does a single binary `SET` per
 * request instead of a CPU-bound encode plus a larger `SET`.
 *
 * A body lives with its job: on the queue Valkey when that is separate
 * (JobDataRedis), so a restart of the cache Valkey loses neither. A body
 * stored on the cache Valkey before the queue Valkey was split off is still
 * read from there, and deleted there, until the queue hand-over
 * (QueueHandover) has moved it.
 */

/*
 * Prefix every key with this namespace so cache audits / scans
 * can find orphans easily and so we don't collide with any other
 * Redis key (BullMQ uses `bull:`, GlobalCache uses its own
 * `<namespace>-<key>` shape).
 */
const KEY_PREFIX: string = "telemetry:body:";
/*
 * How long a body outlives its enqueue. The worker normally picks the job up
 * in seconds and deletes the body once it is stored (deleteBody), or once
 * the job fails for good (ProcessTelemetry), so the TTL only reclaims
 * orphans: a crash between storing the body and queueing its job, a delete
 * that did not reach Valkey.
 *
 * It used to be an hour, and a body that ran out before its job ran was
 * decoded as an empty batch and dropped without a trace. A job can now be
 * held for an hour, and tried three times, while ClickHouse refuses inserts
 * (TelemetryFanInWriter's HOLD, DON'T DROP) - and a worker refreshes the
 * TTL of a body whose job runs that long (refreshTtl) - so the TTL is six
 * hours: longer than a job is ever held, so its body is there when it is
 * tried again. It costs no memory in steady state - stored batches are
 * deleted - and Valkey's memory is capped anyway: the edge refuses new
 * batches (429) once it fills (TelemetryIngestShedding).
 * TELEMETRY_BODY_TTL_SECONDS overrides it. OneUptime Health reads the
 * same lifetime: a Telemetry queue whose oldest batch waited longer is
 * losing telemetry, and its finding says so (HealthThresholds, #12768).
 */
export const DEFAULT_BODY_TTL_SECONDS: number = TELEMETRY_BODY_LIFETIME_SECONDS;

export function readBodyTtlSecondsFromEnv(): number {
  return parseIntEnvVar("TELEMETRY_BODY_TTL_SECONDS", DEFAULT_BODY_TTL_SECONDS);
}

const TTL_SECONDS: number = readBodyTtlSecondsFromEnv();

/*
 * How long readBody waits for the shared Redis client to (re)connect before
 * it fails the attempt. A worker pod that has just started takes jobs from
 * BullMQ, on BullMQ's own connection, before that client is ready: right
 * after a rollout of the test environment, 1,278 reads failed within one
 * minute. A telemetry job gets three attempts, five and ten seconds apart
 * (Queue.ts), so a slow connect could use them all up and drop an OTLP batch
 * — spans missing from many traces, their children shown as "missing a
 * parent". Waiting turns that window into a short delay; a Redis that is
 * really down still fails the job, a little later.
 */
export const REDIS_READY_WAIT_MS: number = 15_000;
const REDIS_READY_POLL_MS: number = 250;

export default class TelemetryBodyStore {
  // REDIS_READY_WAIT_MS; tests shorten it.
  public static redisReadyWaitMs: number = REDIS_READY_WAIT_MS;

  // What the queue hand-over (QueueHandover) moves to the queue Valkey.
  public static readonly KEY_PREFIXES: ReadonlyArray<string> = [KEY_PREFIX];

  /*
   * Persist a raw payload buffer and return the lookup key that
   * should be carried in the BullMQ job data. Throws if Redis is
   * unavailable — callers (the HTTP enqueue path) propagate that
   * as a 5xx, which is correct: we can't ingest without storage.
   */
  public static async storeBody(buffer: Buffer): Promise<string> {
    const startNs: bigint = process.hrtime.bigint();
    let outcome: "success" | "error" = "error";
    try {
      const client: ClientType | null = JobDataRedis.getClient();
      if (!client || !JobDataRedis.isConnected()) {
        throw new Error("Redis not connected; cannot store telemetry body");
      }

      const key: string = `${KEY_PREFIX}${ObjectID.generate().toString()}`;

      /*
       * ioredis' `set` signature accepts a Buffer for `value` and
       * keeps it binary on the wire (no UTF-8 conversion). `"EX"`
       * sets the TTL atomically with the write so we never end up
       * with a body that has no expiry.
       */
      await client.set(key, buffer, "EX", TTL_SECONDS);
      outcome = "success";

      if (buffer.byteLength > 0) {
        try {
          AppMetrics.getTelemetryBodyStoreBytesCounter().add(
            buffer.byteLength,
            { operation: "store" },
          );
        } catch {
          // Ignore metric errors.
        }
      }

      return key;
    } finally {
      try {
        AppMetrics.getTelemetryBodyStoreOperationCounter().add(1, {
          operation: "store",
          outcome,
        });
        AppMetrics.getTelemetryBodyStoreOperationDuration().record(
          Number(process.hrtime.bigint() - startNs) / 1e6,
          { operation: "store" },
        );
      } catch {
        // Ignore metric errors.
      }
    }
  }

  /*
   * Fetch the raw payload buffer for a given key WITHOUT deleting it.
   * Returns `null` if the key is gone (the TTL elapsed before the worker
   * got to it, or it was never stored).
   *
   * The body is deliberately NOT deleted on read. A worker job can fail a
   * transient downstream error (e.g. "ClickHouse ingest client is not
   * connected" while a freshly-deployed pod warms up) AFTER the body has
   * been read; if we deleted here, every BullMQ retry would then decode an
   * empty payload and fail permanently with a misleading "Invalid
   * resourceSpans format", masking the real first-attempt error. Leaving
   * the body in place lets the retry re-read and succeed. The body is
   * reclaimed by deleteBody() once the job succeeds, with the TTL as the
   * backstop for jobs that are dropped or exhaust their retries.
   */
  public static async readBody(key: string): Promise<Buffer | null> {
    const startNs: bigint = process.hrtime.bigint();
    let outcome: "success" | "expired" | "error" = "error";
    try {
      const client: ClientType | null = await TelemetryBodyStore.waitForRedis(
        TelemetryBodyStore.redisReadyWaitMs,
      );
      if (!client) {
        throw new Error("Redis not connected; cannot read telemetry body");
      }

      let buffer: Buffer | null = await client.getBuffer(key);

      /*
       * Not on the queue Valkey: a body stored on the cache Valkey before
       * the queue Valkey was split off, which the queue hand-over has not
       * moved yet. A failed read there fails the attempt, as one here does.
       */
      if (!buffer) {
        const leftover: ClientType | null = JobDataRedis.getLeftoverClient();

        if (leftover) {
          buffer = await leftover.getBuffer(key);
        }
      }

      if (!buffer) {
        outcome = "expired";
        try {
          AppMetrics.getIngestRejectedCounter().add(1, {
            "telemetry.signal": "unknown",
            "telemetry.surface": "body-store",
            reason: "expired_body",
          });
        } catch {
          // Ignore metric errors.
        }
        logger.warn(
          `TelemetryBodyStore: body key not found or expired (${key}). What its job stored under it is gone.`,
          { service: "telemetry" },
        );
        return null;
      }

      outcome = "success";
      if (buffer.byteLength > 0) {
        try {
          AppMetrics.getTelemetryBodyStoreBytesCounter().add(
            buffer.byteLength,
            { operation: "read" },
          );
        } catch {
          // Ignore metric errors.
        }
      }

      return buffer;
    } finally {
      try {
        AppMetrics.getTelemetryBodyStoreOperationCounter().add(1, {
          operation: "read",
          outcome,
        });
        AppMetrics.getTelemetryBodyStoreOperationDuration().record(
          Number(process.hrtime.bigint() - startNs) / 1e6,
          { operation: "read" },
        );
      } catch {
        // Ignore metric errors.
      }
    }
  }

  /*
   * The client bodies are kept on (JobDataRedis: the queue Valkey's when it
   * is separate, the shared one otherwise) once it is connected, or null if
   * it is not within timeoutMs (see REDIS_READY_WAIT_MS). Returns at once
   * when it already is.
   */
  public static async waitForRedis(
    timeoutMs: number,
  ): Promise<ClientType | null> {
    const deadline: number = Date.now() + timeoutMs;

    for (;;) {
      const client: ClientType | null = JobDataRedis.getClient();
      if (client && JobDataRedis.isConnected()) {
        return client;
      }
      if (Date.now() >= deadline) {
        return null;
      }
      await Sleep.sleep(REDIS_READY_POLL_MS);
    }
  }

  /*
   * Gives a body its full TTL again, from now: for a job that has been
   * running for a long time - held while ClickHouse refuses its rows - so
   * that if its worker stops, the body is still there for the worker that
   * tries the job next. Best effort and fire-and-forget, like deleteBody.
   * On the cache Valkey too while the queue Valkey is separate: the body
   * may not have been moved yet.
   */
  public static refreshTtl(key: string): void {
    for (const client of TelemetryBodyStore.getClientsHoldingBodies()) {
      client.expire(key, TTL_SECONDS).catch((err: Error) => {
        logger.warn(`TelemetryBodyStore: EXPIRE failed for ${key}`);
        logger.warn(err);
      });
    }
  }

  /*
   * Best-effort reclaim of a consumed body. Called once the worker job
   * succeeds, or fails for good, so the blob does not linger for the full
   * TTL. The DEL is
   * fire-and-forget — leaving an orphan until TTL_SECONDS is cheap, and a
   * delete must never block (or fail) an already-successful job. A missing
   * key or a disconnected Redis is a no-op (the TTL reclaims it). On the
   * cache Valkey too while the queue Valkey is separate, where a body read
   * from there still is.
   */
  public static async deleteBody(key: string): Promise<void> {
    for (const client of TelemetryBodyStore.getClientsHoldingBodies()) {
      client.del(key).catch((err: Error) => {
        logger.warn(`TelemetryBodyStore: DEL failed for ${key}`);
        logger.warn(err);
      });
    }
  }

  /*
   * Where a body may be: the client bodies are kept on, while it is
   * connected, and the cache Valkey's while the queue Valkey is separate.
   */
  private static getClientsHoldingBodies(): Array<ClientType> {
    const clients: Array<ClientType> = [];
    const client: ClientType | null = JobDataRedis.getConnectedClient();

    if (client) {
      clients.push(client);
    }

    const leftover: ClientType | null = JobDataRedis.getLeftoverClient();

    if (leftover && leftover !== client) {
      clients.push(leftover);
    }

    return clients;
  }
}
