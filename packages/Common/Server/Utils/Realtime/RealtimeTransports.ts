import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import AppMetrics from "../Telemetry/AppMetrics";
import RealtimeTransportsUtil, {
  REALTIME_TRANSPORTS_WINDOW_HOURS,
  RealtimeTransport,
  RealtimeTransportCounts,
} from "../../../Types/Realtime/RealtimeTransports";

/*
 * THE TRANSPORT EACH LIVE UPDATES CONNECTION OPENED ON, COUNTED (#12976).
 *
 * Every connection this App server accepts is counted by the transport it
 * opened on - WebSocket, or long-polling when the browser's WebSocket did
 * not get through - and again when a long-polling one upgrades to WebSocket
 * (Types/Realtime/RealtimeTransports): one add, in memory, nothing logged.
 * The counts go to Valkey at most every FLUSH_EVERY_MS, into the hour they
 * fell in, which every App server adds to, with the moment counting began;
 * OneUptime Health reads the last day's (read). Each is also a point of
 * the oneuptime.realtime.connection.count metric, by transport.
 *
 * A count that could not be written is kept for the next write; a read
 * that cannot reach Valkey says it could not read, never "none".
 */

export const REALTIME_TRANSPORTS_KEY_PREFIX: string = "realtime-transports";

// When counting began: kept while counts keep coming, a week after the last.
export const REALTIME_TRANSPORTS_SINCE_KEY: string = `${REALTIME_TRANSPORTS_KEY_PREFIX}-since`;

const WINDOW_MS: number = 60 * 60 * 1000;

// An hour's counts are kept a little longer than the day read.
const WINDOW_TTL_SECONDS: number =
  (REALTIME_TRANSPORTS_WINDOW_HOURS + 2) * 60 * 60;

const SINCE_TTL_SECONDS: number = 7 * 24 * 60 * 60;

// How often the counts go to Valkey, while there are any.
export const REALTIME_TRANSPORTS_FLUSH_EVERY_MS: number = 10 * 1000;

// The part of a Valkey pipeline this uses: ioredis's, or a test's.
export interface RealtimeTransportsPipeline {
  hincrby(key: string, field: string, increment: number): unknown;
  expire(key: string, seconds: number): unknown;
  hgetall(key: string): unknown;
  set(
    key: string,
    value: string,
    expiry: "EX",
    seconds: number,
    mode: "NX",
  ): unknown;
  get(key: string): unknown;
  exec(): Promise<Array<[Error | null, unknown]> | null>;
}

export interface RealtimeTransportsClient {
  pipeline(): RealtimeTransportsPipeline;
}

// What a connection says of itself: socket.io's Socket, whose conn is engine.io's.
export interface RealtimeTransportsSocket {
  conn?:
    | {
        transport?: { name?: unknown } | null | undefined;
        once?:
          | ((event: "upgrade", listener: () => void) => unknown)
          | undefined;
      }
    | null
    | undefined;
}

// What watch listens to: a socket.io server.
export interface RealtimeTransportsSource {
  on(
    event: "connection",
    listener: (socket: RealtimeTransportsSocket) => void,
  ): unknown;
}

const readClock: () => number = (): number => {
  return Date.now();
};

const readValkey: () => RealtimeTransportsClient | null =
  (): RealtimeTransportsClient | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    return Redis.getClient() as unknown as RealtimeTransportsClient | null;
  };

const recordMetric: (transport: RealtimeTransport) => void = (
  transport: RealtimeTransport,
): void => {
  try {
    if (typeof AppMetrics.getRealtimeConnectionCounter === "function") {
      AppMetrics.getRealtimeConnectionCounter().add(1, {
        [AppMetrics.REALTIME_TRANSPORT_ATTRIBUTE]: transport,
      });
    }
  } catch (err) {
    logger.debug(err);
  }
};

export class RealtimeTransports {
  private pending: Map<RealtimeTransport, number> = new Map();
  private timer: ReturnType<typeof setTimeout> | null = null;

  public constructor(
    private readonly client: () => RealtimeTransportsClient | null = readValkey,
    private readonly now: () => number = readClock,
    private readonly metric: (
      transport: RealtimeTransport,
    ) => void = recordMetric,
  ) {}

  // The key of the hour a moment falls in.
  public static getWindowKey(at: number): string {
    return `${REALTIME_TRANSPORTS_KEY_PREFIX}-${Math.floor(at / WINDOW_MS)}`;
  }

  // Counts every connection a socket.io server accepts. Never throws.
  public watch(source: RealtimeTransportsSource | null | undefined): void {
    try {
      source?.on("connection", (socket: RealtimeTransportsSocket): void => {
        this.recordConnection(socket);
      });
    } catch (err) {
      logger.debug("Could not watch which way live updates connect.");
      logger.debug(err);
    }
  }

  /*
   * One connection, by the transport it opened on, and its upgrade to
   * WebSocket when it makes one. Never throws.
   */
  public recordConnection(socket: RealtimeTransportsSocket): void {
    try {
      const name: unknown = socket?.conn?.transport?.name;

      if (name === RealtimeTransport.WebSocket) {
        this.record(RealtimeTransport.WebSocket);
        return;
      }

      if (name !== RealtimeTransport.Polling) {
        return;
      }

      this.record(RealtimeTransport.Polling);
      socket.conn?.once?.("upgrade", (): void => {
        this.record(RealtimeTransport.Upgraded);
      });
    } catch (err) {
      logger.debug("Could not count a live updates connection.");
      logger.debug(err);
    }
  }

  public record(transport: RealtimeTransport): void {
    this.pending.set(transport, (this.pending.get(transport) || 0) + 1);
    this.metric(transport);
    this.scheduleFlush();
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
    }, REALTIME_TRANSPORTS_FLUSH_EVERY_MS);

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
   * Adds this server's counts to the current hour in Valkey, and keeps when
   * counting began. Never throws: counts that could not be written stay,
   * for the next write.
   */
  public async flush(): Promise<void> {
    if (this.pending.size === 0) {
      return;
    }

    const counts: Map<RealtimeTransport, number> = this.pending;
    this.pending = new Map();

    try {
      const client: RealtimeTransportsClient | null = this.client();

      if (!client) {
        throw new Error("Valkey is not connected.");
      }

      const now: number = this.now();
      const key: string = RealtimeTransports.getWindowKey(now);
      const pipeline: RealtimeTransportsPipeline = client.pipeline();

      for (const [transport, count] of counts) {
        pipeline.hincrby(key, transport, count);
      }

      pipeline.expire(key, WINDOW_TTL_SECONDS);
      pipeline.set(
        REALTIME_TRANSPORTS_SINCE_KEY,
        new Date(now).toISOString(),
        "EX",
        SINCE_TTL_SECONDS,
        "NX",
      );
      pipeline.expire(REALTIME_TRANSPORTS_SINCE_KEY, SINCE_TTL_SECONDS);

      for (const [err] of (await pipeline.exec()) || []) {
        if (err) {
          throw err;
        }
      }
    } catch (err) {
      for (const [transport, count] of counts) {
        this.pending.set(transport, (this.pending.get(transport) || 0) + count);
      }

      logger.debug("Could not count which way live updates connect.");
      logger.debug(err);
      this.scheduleFlush();
    }
  }

  /*
   * The connections every App server accepted in the last day, by
   * transport; null when Valkey cannot be read.
   */
  public async read(): Promise<RealtimeTransportCounts | null> {
    await this.flush();

    try {
      const client: RealtimeTransportsClient | null = this.client();

      if (!client) {
        return null;
      }

      const now: number = this.now();
      const pipeline: RealtimeTransportsPipeline = client.pipeline();

      pipeline.get(REALTIME_TRANSPORTS_SINCE_KEY);

      for (
        let hour: number = 0;
        hour < REALTIME_TRANSPORTS_WINDOW_HOURS;
        hour++
      ) {
        pipeline.hgetall(
          RealtimeTransports.getWindowKey(now - hour * WINDOW_MS),
        );
      }

      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      if (!results) {
        return null;
      }

      const windows: Array<Record<string, unknown>> = [];
      let since: string | null = null;

      for (const [index, [err, value]] of results.entries()) {
        if (err) {
          throw err;
        }

        if (index === 0) {
          since = typeof value === "string" ? value : null;
          continue;
        }

        if (value && typeof value === "object" && !Array.isArray(value)) {
          windows.push(value as Record<string, unknown>);
        }
      }

      return RealtimeTransportsUtil.add(windows, since, now);
    } catch (err) {
      logger.debug("Could not read which way live updates connect.");
      logger.debug(err);
      return null;
    }
  }
}

export default new RealtimeTransports();
