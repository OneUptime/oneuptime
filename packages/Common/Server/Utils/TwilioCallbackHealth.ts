import Redis from "../Infrastructure/Redis";
import logger from "./Logger";
import {
  TWILIO_CALLBACK_KEYS,
  TWILIO_CALLBACKS_WINDOW_MS,
  TwilioCallbackKey,
  TwilioCallbackKindReading,
  readTwilioCallbackReason,
} from "../../Types/InstallationHealth/TwilioCallbacks";

/*
 * TWILIO'S CALLBACKS, COUNTED FOR ONEUPTIME HEALTH (#12940).
 *
 * Each callback Twilio makes - an SMS's delivery status, how a call ended,
 * who answered an on-call call, the key a responder pressed - is checked
 * against Twilio's signature (TwilioWebhookSignature). One refused is
 * logged (TwilioCallbackRefusalLog) and counted here, by kind, with when
 * and why - the reason names no token and no auth token - and one accepted
 * is noted, by kind, with when. In memory first, whatever the rate, then
 * in Valkey at most every FLUSH_EVERY_MS: the refusals into the hour they
 * fell in, which every App server adds to, and the last refusal and the
 * last acceptance of each kind. OneUptime Health reads the last day
 * (read, Types/InstallationHealth/TwilioCallbacks).
 *
 * A count Valkey did not take is kept for the next write; a read Valkey
 * does not answer is null, never "none". Nothing here throws.
 */

// The callbacks Twilio makes to OneUptime, each counted on its own.
export enum TwilioCallbackKind {
  SmsStatus = "SMS status callback",
  CallStatus = "call status callback",
  CallAnsweringMachine = "call answering machine callback",
  Keypad = "keypad callback",
}

// How OneUptime Health and Valkey name each kind.
export const TWILIO_CALLBACK_KEY_OF_KIND: Readonly<
  Record<TwilioCallbackKind, TwilioCallbackKey>
> = {
  [TwilioCallbackKind.SmsStatus]: TwilioCallbackKey.SmsStatus,
  [TwilioCallbackKind.CallStatus]: TwilioCallbackKey.CallStatus,
  [TwilioCallbackKind.CallAnsweringMachine]:
    TwilioCallbackKey.CallAnsweringMachine,
  [TwilioCallbackKind.Keypad]: TwilioCallbackKey.Keypad,
};

export const TWILIO_CALLBACK_HEALTH_KEY_PREFIX: string = "twilio-callbacks";

// The refusals are counted by the hour, and a day of hours is read.
export const TWILIO_CALLBACK_REFUSALS_WINDOW_MS: number = 60 * 60 * 1000;

// How often the counts go to Valkey, while there are any.
export const TWILIO_CALLBACK_HEALTH_FLUSH_EVERY_MS: number = 10 * 1000;

/*
 * How often one App server writes again that a kind of callback was
 * accepted: Twilio calls back for every SMS and call, and the minute is
 * all OneUptime Health needs to know.
 */
export const TWILIO_CALLBACK_ACCEPTED_REWRITE_MS: number = 60 * 1000;

// How long Valkey keeps an hour's counts, and the last refusal and acceptance.
const KEY_TTL_SECONDS: number = Math.round(
  (2 * TWILIO_CALLBACKS_WINDOW_MS) / 1000,
);

const LAST_KEY: string = `${TWILIO_CALLBACK_HEALTH_KEY_PREFIX}-last`;

// The part of a Valkey pipeline this uses: ioredis's, or a test's.
export interface TwilioCallbackHealthPipeline {
  hincrby(key: string, field: string, increment: number): unknown;
  hset(key: string, field: string, value: string): unknown;
  expire(key: string, seconds: number): unknown;
  hgetall(key: string): unknown;
  exec(): Promise<Array<[Error | null, unknown]> | null>;
}

export interface TwilioCallbackHealthClient {
  pipeline(): TwilioCallbackHealthPipeline;
}

interface RefusalNoted {
  at: number;
  reason: string;
}

const readValkey: () => TwilioCallbackHealthClient | null =
  (): TwilioCallbackHealthClient | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    return Redis.getClient() as unknown as TwilioCallbackHealthClient | null;
  };

const readClock: () => number = (): number => {
  return Date.now();
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const time: number = typeof value === "string" ? Number(value) : Number.NaN;

  return Number.isFinite(time) && time > 0
    ? new Date(time).toISOString()
    : null;
};

const readCount: (value: unknown) => number = (value: unknown): number => {
  const count: number = typeof value === "string" ? Number(value) : Number.NaN;

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

export class TwilioCallbackHealthCounter {
  private refusals: Map<TwilioCallbackKey, number> = new Map();
  private lastRefusals: Map<TwilioCallbackKey, RefusalNoted> = new Map();
  private lastAcceptances: Map<TwilioCallbackKey, number> = new Map();
  // When this server last wrote an acceptance of each kind.
  private acceptancesWritten: Map<TwilioCallbackKey, number> = new Map();
  private timer: ReturnType<typeof setTimeout> | null = null;

  public constructor(
    private readonly client: () => TwilioCallbackHealthClient | null = readValkey,
    private readonly now: () => number = readClock,
  ) {}

  // The key of the hour a moment falls in.
  public static getWindowKey(at: number): string {
    return `${TWILIO_CALLBACK_HEALTH_KEY_PREFIX}-refused-${Math.floor(
      at / TWILIO_CALLBACK_REFUSALS_WINDOW_MS,
    )}`;
  }

  // One callback refused, and why - a reason without any token. Never throws.
  public recordRefused(data: {
    kind: TwilioCallbackKind;
    reason: string;
  }): void {
    try {
      const key: TwilioCallbackKey = TWILIO_CALLBACK_KEY_OF_KIND[data.kind];

      if (!key) {
        return;
      }

      this.refusals.set(key, (this.refusals.get(key) || 0) + 1);
      this.lastRefusals.set(key, {
        at: this.now(),
        reason: readTwilioCallbackReason(data.reason) || "Unknown reason.",
      });
      this.scheduleFlush();
    } catch {
      // A count is never worth an answer.
    }
  }

  /*
   * One callback accepted: written at most every
   * TWILIO_CALLBACK_ACCEPTED_REWRITE_MS by this server. Never throws.
   */
  public recordAccepted(kind: TwilioCallbackKind): void {
    try {
      const key: TwilioCallbackKey = TWILIO_CALLBACK_KEY_OF_KIND[kind];

      if (!key) {
        return;
      }

      const at: number = this.now();
      const written: number | undefined = this.acceptancesWritten.get(key);

      if (
        written !== undefined &&
        at - written < TWILIO_CALLBACK_ACCEPTED_REWRITE_MS
      ) {
        return;
      }

      this.acceptancesWritten.set(key, at);
      this.lastAcceptances.set(key, at);
      this.scheduleFlush();
    } catch {
      // A count is never worth an answer.
    }
  }

  // How many refusals are counted here and not yet in Valkey.
  public getPendingCount(): number {
    let count: number = 0;

    for (const each of this.refusals.values()) {
      count += each;
    }

    return count;
  }

  public stop(): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  // Forget everything this server holds: for tests.
  public clear(): void {
    this.stop();
    this.refusals = new Map();
    this.lastRefusals = new Map();
    this.lastAcceptances = new Map();
    this.acceptancesWritten = new Map();
  }

  private hasPending(): boolean {
    return (
      this.refusals.size > 0 ||
      this.lastRefusals.size > 0 ||
      this.lastAcceptances.size > 0
    );
  }

  private scheduleFlush(): void {
    if (this.timer) {
      return;
    }

    this.timer = setTimeout((): void => {
      this.timer = null;
      this.flush().catch((): void => {
        // flush never rejects.
      });
    }, TWILIO_CALLBACK_HEALTH_FLUSH_EVERY_MS);

    // The timer never keeps the process alive.
    this.timer.unref?.();
  }

  /*
   * Writes what this server counted to Valkey. Never throws: what could not
   * be written stays, for the next write.
   */
  public async flush(): Promise<void> {
    if (!this.hasPending()) {
      return;
    }

    const refusals: Map<TwilioCallbackKey, number> = this.refusals;
    const lastRefusals: Map<TwilioCallbackKey, RefusalNoted> =
      this.lastRefusals;
    const lastAcceptances: Map<TwilioCallbackKey, number> =
      this.lastAcceptances;

    this.refusals = new Map();
    this.lastRefusals = new Map();
    this.lastAcceptances = new Map();

    try {
      const client: TwilioCallbackHealthClient | null = this.client();

      if (!client) {
        throw new Error("Valkey is not connected.");
      }

      const pipeline: TwilioCallbackHealthPipeline = client.pipeline();

      if (refusals.size > 0) {
        const windowKey: string = TwilioCallbackHealthCounter.getWindowKey(
          this.now(),
        );

        for (const [key, count] of refusals) {
          pipeline.hincrby(windowKey, key, count);
        }

        pipeline.expire(windowKey, KEY_TTL_SECONDS);
      }

      for (const [key, refusal] of lastRefusals) {
        pipeline.hset(LAST_KEY, `${key}:refusedAt`, String(refusal.at));
        pipeline.hset(LAST_KEY, `${key}:reason`, refusal.reason);
      }

      for (const [key, at] of lastAcceptances) {
        pipeline.hset(LAST_KEY, `${key}:acceptedAt`, String(at));
      }

      pipeline.expire(LAST_KEY, KEY_TTL_SECONDS);

      for (const [err] of (await pipeline.exec()) || []) {
        if (err) {
          throw err;
        }
      }
    } catch (err) {
      for (const [key, count] of refusals) {
        this.refusals.set(key, (this.refusals.get(key) || 0) + count);
      }

      for (const [key, refusal] of lastRefusals) {
        const newer: RefusalNoted | undefined = this.lastRefusals.get(key);

        if (!newer || newer.at < refusal.at) {
          this.lastRefusals.set(key, refusal);
        }
      }

      for (const [key, at] of lastAcceptances) {
        this.lastAcceptances.set(
          key,
          Math.max(this.lastAcceptances.get(key) || 0, at),
        );
      }

      logger.debug("Could not count the Twilio callbacks.");
      logger.debug(err);
      this.scheduleFlush();
    }
  }

  /*
   * Every kind's refusals in the last day, by every App server, with the
   * last refusal and the last acceptance of each; null when Valkey cannot
   * be read.
   */
  public async read(): Promise<Array<TwilioCallbackKindReading> | null> {
    await this.flush();

    try {
      const client: TwilioCallbackHealthClient | null = this.client();

      if (!client) {
        return null;
      }

      const now: number = this.now();
      // The hour now is in, and the day of hours before it.
      const windows: number =
        Math.ceil(
          TWILIO_CALLBACKS_WINDOW_MS / TWILIO_CALLBACK_REFUSALS_WINDOW_MS,
        ) + 1;
      const pipeline: TwilioCallbackHealthPipeline = client.pipeline();

      for (let window: number = 0; window < windows; window++) {
        pipeline.hgetall(
          TwilioCallbackHealthCounter.getWindowKey(
            now - window * TWILIO_CALLBACK_REFUSALS_WINDOW_MS,
          ),
        );
      }

      pipeline.hgetall(LAST_KEY);

      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      if (!results || results.length !== windows + 1) {
        return null;
      }

      const hashes: Array<Record<string, unknown>> = [];

      for (const [err, value] of results) {
        if (err) {
          throw err;
        }

        hashes.push(
          value && typeof value === "object" && !Array.isArray(value)
            ? (value as Record<string, unknown>)
            : {},
        );
      }

      const last: Record<string, unknown> = hashes[windows] || {};

      return TWILIO_CALLBACK_KEYS.map(
        (key: TwilioCallbackKey): TwilioCallbackKindReading => {
          let refused: number = 0;

          for (const hash of hashes.slice(0, windows)) {
            refused += readCount(hash[key]);
          }

          const lastRefusedAt: string | null = readTime(
            last[`${key}:refusedAt`],
          );

          return {
            kind: key,
            refused: refused,
            lastRefusedAt: lastRefusedAt,
            lastRefusalReason: lastRefusedAt
              ? readTwilioCallbackReason(last[`${key}:reason`])
              : null,
            lastAcceptedAt: readTime(last[`${key}:acceptedAt`]),
          };
        },
      );
    } catch (err) {
      logger.debug("Could not read the Twilio callbacks counted.");
      logger.debug(err);
      return null;
    }
  }
}

const TwilioCallbackHealth: TwilioCallbackHealthCounter =
  new TwilioCallbackHealthCounter();

export default TwilioCallbackHealth;
