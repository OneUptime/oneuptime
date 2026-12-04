import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { createHash } from "crypto";

/*
 * When OneUptime last RECEIVED a request on an Incoming Request monitor's URL,
 * kept in Redis per secret key, as epoch milliseconds.
 *
 * Why this exists: the ingest endpoint answers 2xx and queues the request,
 * and a Telemetry worker evaluates it later. The time a heartbeat is
 * persisted is therefore the time a worker got to it, not the time it
 * arrived - and the heartbeat cron, which judges "received in the last N
 * minutes" every 30 seconds, used to read only that persisted time. Any
 * Telemetry backlog longer than the window then looked exactly like a sender
 * that had stopped, and every heartbeat monitor on the platform flipped
 * Offline together while its sender was still getting 2xx responses. Same-
 * monitor coalescing made it worse: a request that arrives while the
 * monitor's previous job is still WAITING in the queue gets no job of its
 * own, so under a backlog a monitor's persisted heartbeat advanced only once
 * per trip through the queue.
 *
 * The receipt time is recorded at the edge, when the request arrives, so
 * liveness no longer depends on how far behind the queue is or on which
 * coalesced payload survives:
 *
 *   - the ingest endpoint advances the marker on every request (advanceIfTracked),
 *   - the ingest worker and the heartbeat cron create or advance it and read
 *     back the latest receipt (track), which is what they persist and judge.
 *
 * The endpoint is unauthenticated - anyone can POST to any secret key - so it
 * may only ADVANCE a marker that a trusted caller already created. The worker
 * creates one only after it has resolved the key to a monitor, and the cron
 * only for monitors it is checking, so a flood of made-up keys never creates
 * a single Redis key.
 *
 * Every call is best effort. A Redis failure falls back to the time the
 * caller already had - exactly the behaviour before this store existed - and
 * never fails the request, the ingest job or the cron tick.
 */
export default class IncomingRequestReceivedAtStore {
  public static readonly NAMESPACE: string = "incoming-request-received-at";

  /*
   * The cron re-arms the expiry of every monitor it checks every 30 seconds
   * and each request re-arms it again, so the TTL only has to outlive gaps in
   * both - a worker outage, a long queue backlog. A day is far beyond either,
   * and still lets markers of deleted or paused monitors age out.
   */
  public static readonly EXPIRES_IN_SECONDS: number =
    OneUptimeDate.getSecondsInDays(1);

  /*
   * The note of since when the store has kept arrivals (getKeepingSince),
   * in the markers' namespace. A marker is named by a SHA-256 in hex, so no
   * secret key's marker can be named this.
   */
  public static readonly KEEPING_SINCE_KEY: string = "keeping-since";

  /*
   * Ingest edge: record that a request on this secret key arrived at
   * receivedAt, if the key is one a trusted caller has registered. Never
   * creates a key and never throws.
   */
  @CaptureSpan()
  public static async advanceIfTracked(data: {
    secretKey: string | ObjectID;
    receivedAt: Date;
  }): Promise<void> {
    const key: string | null = this.getKey(data.secretKey);
    const receivedAtInMs: number | null = this.toEpochMs(data.receivedAt);

    if (!key || receivedAtInMs === null) {
      return;
    }

    try {
      await GlobalCache.setNumberIfGreater(
        this.NAMESPACE,
        key,
        receivedAtInMs,
        {
          expiresInSeconds: this.EXPIRES_IN_SECONDS,
          onlyIfExists: true,
        },
      );
    } catch (err) {
      logger.error(
        "Could not record the arrival of an incoming request. The heartbeat falls back to the time it is processed.",
      );
      logger.error(err);
    }
  }

  /*
   * Ingest edge: whether a trusted caller has registered this secret key -
   * that is, whether it is a real monitor's key the worker or the cron saw
   * in the last day. The endpoint looks a key up in Postgres only when it is
   * (IncomingRequestSecretGate), so a flood of made-up keys costs it no
   * database read. False when Redis cannot say; never throws.
   */
  @CaptureSpan()
  public static async isTracked(
    secretKey: string | ObjectID | null | undefined,
  ): Promise<boolean> {
    const key: string | null = this.getKey(secretKey);

    if (!key) {
      return false;
    }

    try {
      return (await GlobalCache.getString(this.NAMESPACE, key)) !== null;
    } catch (err) {
      logger.debug(
        "Could not read whether an incoming request monitor's key is tracked.",
      );
      logger.debug(err);
      return false;
    }
  }

  /*
   * Ingest worker and heartbeat cron: create or advance the marker with
   * receivedAt and return the latest receipt OneUptime knows of for this
   * secret key - never earlier than receivedAt. Falls back to receivedAt when
   * there is no secret key or Redis is unavailable.
   */
  @CaptureSpan()
  public static async track(data: {
    secretKey: string | ObjectID | null | undefined;
    receivedAt: Date;
  }): Promise<Date> {
    const receivedAtInMs: number | null = this.toEpochMs(data.receivedAt);

    if (receivedAtInMs === null) {
      return data.receivedAt;
    }

    const receivedAt: Date = new Date(receivedAtInMs);
    const key: string | null = this.getKey(data.secretKey);

    if (!key) {
      return receivedAt;
    }

    try {
      const latestInMs: number | null = await GlobalCache.setNumberIfGreater(
        this.NAMESPACE,
        key,
        receivedAtInMs,
        {
          expiresInSeconds: this.EXPIRES_IN_SECONDS,
        },
      );

      if (latestInMs === null || latestInMs <= receivedAtInMs) {
        return receivedAt;
      }

      return new Date(latestInMs);
    } catch (err) {
      logger.error(
        "Could not read when this incoming request monitor last received a request. Falling back to the stored time.",
      );
      logger.error(err);
      return receivedAt;
    }
  }

  /*
   * Pipelined batch version of `track` for heartbeat sweeps: creates or
   * advances every monitor's arrival marker in a single Redis pipeline round
   * trip instead of N sequential EVAL calls (#11746). Falls back per-item to
   * each monitor's stored `receivedAt` when Redis is disconnected or errors.
   */
  @CaptureSpan()
  public static async trackBatch(
    items: Array<{
      secretKey: string | ObjectID | null | undefined;
      receivedAt: Date;
    }>,
  ): Promise<Array<Date>> {
    if (items.length === 0) {
      return [];
    }

    const fallback: Array<Date> = items.map(
      (item: { receivedAt: Date }): Date => {
        const ms: number | null = this.toEpochMs(item.receivedAt);
        return ms !== null ? new Date(ms) : item.receivedAt;
      },
    );

    const client: ClientType | null = Redis.getClient();
    if (!client || !Redis.isConnected()) {
      return fallback;
    }

    const script: string =
      "local stored = redis.call('GET', KEYS[1]) " +
      "if not stored and ARGV[3] == '1' then return false end " +
      "local current = stored and tonumber(stored) " +
      "if not current or tonumber(ARGV[1]) > current then " +
      "redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2]) " +
      "return ARGV[1] end " +
      "redis.call('EXPIRE', KEYS[1], ARGV[2]) " +
      "return stored";

    const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
    const pipelineIndices: Array<{ index: number; receivedAtInMs: number }> =
      [];
    const ttlStr: string = String(this.EXPIRES_IN_SECONDS);

    for (let i: number = 0; i < items.length; i++) {
      const item: {
        secretKey: string | ObjectID | null | undefined;
        receivedAt: Date;
      } = items[i]!;
      const receivedAtInMs: number | null = this.toEpochMs(item.receivedAt);
      const key: string | null = this.getKey(item.secretKey);

      if (receivedAtInMs === null || !key) {
        continue;
      }

      pipeline.eval(
        script,
        1,
        `${this.NAMESPACE}-${key}`,
        String(receivedAtInMs),
        ttlStr,
        "0",
      );
      pipelineIndices.push({ index: i, receivedAtInMs: receivedAtInMs });
    }

    if (pipelineIndices.length === 0) {
      return fallback;
    }

    try {
      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      if (!results) {
        return fallback;
      }

      for (let p: number = 0; p < pipelineIndices.length; p++) {
        const entry: { index: number; receivedAtInMs: number } =
          pipelineIndices[p]!;
        const tuple: [Error | null, unknown] | undefined = results[p];
        if (!tuple || tuple[0]) {
          continue;
        }
        const latestInMs: number = Number(tuple[1]);
        if (Number.isFinite(latestInMs) && latestInMs > entry.receivedAtInMs) {
          fallback[entry.index] = new Date(latestInMs);
        }
      }
    } catch (err) {
      logger.error(
        "Could not batch-read incoming request arrival markers. Falling back to stored times.",
      );
      logger.error(err);
    }

    return fallback;
  }

  /*
   * Heartbeat cron: since when the store has kept every arrival, or null
   * when Redis cannot say.
   *
   * A store that comes back empty - its Valkey restarted without its data,
   * was flushed, or failed over to an empty replica - has lost every arrival
   * it held. The cron then re-registers each monitor with the time Postgres
   * kept, which trails the arrivals by however far behind the queue was. On
   * 2026-11-27 that was about eleven minutes: the queue's Valkey restarted
   * empty, and twelve monitors whose senders were up were set Offline within
   * a minute. What the store says of a monitor from before this instant may
   * be that stale time, not a silence it saw.
   *
   * The first call to find the note missing writes now, so the instant is
   * when the store started keeping arrivals again, at most one sweep late.
   * Every call re-arms the note for as long as a marker lives: it lapses only
   * if no sweep runs for that long, and starts again then. Never throws.
   */
  @CaptureSpan()
  public static async getKeepingSince(now: Date): Promise<Date | null> {
    const nowInMs: number | null = this.toEpochMs(now);

    if (nowInMs === null) {
      return null;
    }

    try {
      const startedNow: boolean =
        await GlobalCache.setStringIfNotExistsOrExtend(
          this.NAMESPACE,
          this.KEEPING_SINCE_KEY,
          String(nowInMs),
          {
            expiresInSeconds: this.EXPIRES_IN_SECONDS,
          },
        );

      if (startedNow) {
        logger.info(
          "The incoming request arrival store holds no arrival from before now: it is new, or its Valkey came back empty. A heartbeat monitor it has not heard from since is judged once it has kept arrivals for the monitor's heartbeat window, at most 15 minutes from now.",
        );

        return new Date(nowInMs);
      }

      const stored: string | null = await GlobalCache.getString(
        this.NAMESPACE,
        this.KEEPING_SINCE_KEY,
      );

      // Emptied again between the two calls: it keeps arrivals from now.
      if (stored === null) {
        return new Date(nowInMs);
      }

      const storedInMs: number = Number(stored);

      return Number.isFinite(storedInMs) ? new Date(storedInMs) : null;
    } catch (err) {
      /*
       * Debug, as isTracked: the arrivals read beside it logs a Redis that
       * fails, once per sweep page.
       */
      logger.debug(
        "Could not read since when the incoming request arrival store has kept arrivals. Heartbeat monitors are judged as if it always had.",
      );
      logger.debug(err);
      return null;
    }
  }

  /*
   * The receipt to judge a check at checkedAt by. Markers are written with
   * the clock of whichever pod received the request, so one running slightly
   * ahead can put a receipt after the check that reads it - and the
   * criteria measure that gap without its sign, as if it were a heartbeat
   * that old. Nothing can have been received after the check that observed
   * it, so clamp. Anything that is not a Date (a stored value track() could
   * not parse) is passed through untouched, as it was before this existed.
   */
  public static getReceivedAtAsOf(receivedAt: Date, checkedAt: Date): Date {
    if (
      receivedAt instanceof Date &&
      receivedAt.getTime() > checkedAt.getTime()
    ) {
      return checkedAt;
    }

    return receivedAt;
  }

  /*
   * The secret key travels in the URL, so hash it rather than spell it out in
   * Redis key names. Lower-cased first: Postgres matches the uuid column
   * case-insensitively, so a sender that writes the key in upper case reaches
   * the same monitor and must reach the same marker.
   */
  public static getKey(
    secretKey: string | ObjectID | null | undefined,
  ): string | null {
    const normalized: string = (secretKey?.toString() || "")
      .trim()
      .toLowerCase();

    if (!normalized) {
      return null;
    }

    return createHash("sha256").update(normalized).digest("hex");
  }

  private static toEpochMs(date: Date | string): number | null {
    try {
      const time: number = OneUptimeDate.fromString(date).getTime();
      return Number.isFinite(time) ? Math.floor(time) : null;
    } catch {
      return null;
    }
  }
}
