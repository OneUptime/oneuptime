import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import RealtimeConnectionErrorsUtil, {
  REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES,
  RealtimeConnectionErrorCounts,
  RealtimeConnectionErrorKind,
} from "../../../Types/Realtime/RealtimeConnectionErrors";

/*
 * THE LIVE UPDATES CONNECTIONS THIS APP SERVER REFUSED, COUNTED (#12776).
 *
 * engine.io refuses a connection with a 400 and a `connection_error` event
 * that says why (Types/Realtime/RealtimeConnectionErrors): a WebSocket
 * request whose Upgrade header a proxy dropped, a long-polling request
 * that reached the wrong App server. Each is counted here, in memory, by
 * why - one add, nothing logged, whatever the rate - and the counts go to
 * Valkey at most every FLUSH_EVERY_MS, into the five-minute window they
 * fell in, which every App server adds to. The doctor reads the last
 * hour's windows (read): what all App servers refused, by why.
 *
 * A count that could not be written is kept for the next write; a read
 * that cannot reach Valkey says it could not read, never "none".
 */

export const REALTIME_CONNECTION_ERRORS_KEY_PREFIX: string =
  "realtime-connection-errors";

// Each window's length, and how long Valkey keeps one: twice the hour read.
export const REALTIME_CONNECTION_ERRORS_WINDOW_MS: number = 5 * 60 * 1000;
const KEY_TTL_SECONDS: number =
  2 * REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES * 60;

// How often the counts go to Valkey, while there are any.
export const REALTIME_CONNECTION_ERRORS_FLUSH_EVERY_MS: number = 10 * 1000;

// The part of a Valkey pipeline this uses: ioredis's, or a test's.
export interface RealtimeConnectionErrorsPipeline {
  hincrby(key: string, field: string, increment: number): unknown;
  expire(key: string, seconds: number): unknown;
  hgetall(key: string): unknown;
  exec(): Promise<Array<[Error | null, unknown]> | null>;
}

export interface RealtimeConnectionErrorsClient {
  pipeline(): RealtimeConnectionErrorsPipeline;
}

// What watch listens to: an engine.io server.
export interface RealtimeConnectionErrorsSource {
  on(event: "connection_error", listener: (error: unknown) => void): unknown;
}

const readClock: () => number = (): number => {
  return Date.now();
};

const readValkey: () => RealtimeConnectionErrorsClient | null =
  (): RealtimeConnectionErrorsClient | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    return Redis.getClient() as unknown as RealtimeConnectionErrorsClient | null;
  };

export class RealtimeConnectionErrors {
  private pending: Map<RealtimeConnectionErrorKind, number> = new Map();
  private timer: ReturnType<typeof setTimeout> | null = null;

  public constructor(
    private readonly client: () => RealtimeConnectionErrorsClient | null = readValkey,
    private readonly now: () => number = readClock,
  ) {}

  // The key of the window a moment falls in.
  public static getWindowKey(at: number): string {
    return `${REALTIME_CONNECTION_ERRORS_KEY_PREFIX}-${Math.floor(
      at / REALTIME_CONNECTION_ERRORS_WINDOW_MS,
    )}`;
  }

  // Counts every connection an engine.io server refuses. Never throws.
  public watch(
    source: RealtimeConnectionErrorsSource | null | undefined,
  ): void {
    try {
      source?.on("connection_error", (error: unknown): void => {
        this.record(error);
      });
    } catch (err) {
      logger.debug("Could not watch the live updates connections refused.");
      logger.debug(err);
    }
  }

  // One refused connection. Never throws.
  public record(error: unknown): void {
    const kind: RealtimeConnectionErrorKind =
      RealtimeConnectionErrorsUtil.getKind(error);

    this.pending.set(kind, (this.pending.get(kind) || 0) + 1);
    this.scheduleFlush();
  }

  // How many are counted here and not yet in Valkey.
  public getPendingCount(): number {
    let count: number = 0;

    for (const each of this.pending.values()) {
      count += each;
    }

    return count;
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
    }, REALTIME_CONNECTION_ERRORS_FLUSH_EVERY_MS);

    // The timer never keeps the process alive.
    this.timer.unref?.();
  }

  public stop(): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  /*
   * Adds this server's counts to the current window in Valkey. Never
   * throws: counts that could not be written stay, for the next write.
   */
  public async flush(): Promise<void> {
    if (this.pending.size === 0) {
      return;
    }

    const counts: Map<RealtimeConnectionErrorKind, number> = this.pending;
    this.pending = new Map();

    try {
      const client: RealtimeConnectionErrorsClient | null = this.client();

      if (!client) {
        throw new Error("Valkey is not connected.");
      }

      const key: string = RealtimeConnectionErrors.getWindowKey(this.now());
      const pipeline: RealtimeConnectionErrorsPipeline = client.pipeline();

      for (const [kind, count] of counts) {
        pipeline.hincrby(key, kind, count);
      }

      pipeline.expire(key, KEY_TTL_SECONDS);

      for (const [err] of (await pipeline.exec()) || []) {
        if (err) {
          throw err;
        }
      }
    } catch (err) {
      for (const [kind, count] of counts) {
        this.pending.set(kind, (this.pending.get(kind) || 0) + count);
      }

      logger.debug("Could not count the live updates connections refused.");
      logger.debug(err);
      this.scheduleFlush();
    }
  }

  /*
   * The connections every App server refused in the last hour, by why;
   * null when Valkey cannot be read.
   */
  public async read(): Promise<RealtimeConnectionErrorCounts | null> {
    await this.flush();

    try {
      const client: RealtimeConnectionErrorsClient | null = this.client();

      if (!client) {
        return null;
      }

      const now: number = this.now();
      const windows: number = Math.ceil(
        (REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES * 60 * 1000) /
          REALTIME_CONNECTION_ERRORS_WINDOW_MS,
      );
      const pipeline: RealtimeConnectionErrorsPipeline = client.pipeline();

      for (let window: number = 0; window < windows; window++) {
        pipeline.hgetall(
          RealtimeConnectionErrors.getWindowKey(
            now - window * REALTIME_CONNECTION_ERRORS_WINDOW_MS,
          ),
        );
      }

      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      if (!results) {
        return null;
      }

      const counts: Array<Record<string, unknown>> = [];

      for (const [err, value] of results) {
        if (err) {
          throw err;
        }

        if (value && typeof value === "object" && !Array.isArray(value)) {
          counts.push(value as Record<string, unknown>);
        }
      }

      return RealtimeConnectionErrorsUtil.add(counts);
    } catch (err) {
      logger.debug("Could not read the live updates connections refused.");
      logger.debug(err);
      return null;
    }
  }
}

export default new RealtimeConnectionErrors();
