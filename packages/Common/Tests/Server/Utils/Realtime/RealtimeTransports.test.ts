import { afterEach, describe, expect, test } from "@jest/globals";
import { EventEmitter } from "events";
import {
  REALTIME_TRANSPORTS_SINCE_KEY,
  RealtimeTransports,
  RealtimeTransportsClient,
  RealtimeTransportsPipeline,
  RealtimeTransportsSocket,
} from "../../../../Server/Utils/Realtime/RealtimeTransports";
import { RealtimeTransport } from "../../../../Types/Realtime/RealtimeTransports";

/*
 * THE TRANSPORT EACH LIVE UPDATES CONNECTION OPENED ON, COUNTED (#12976).
 *
 * An App server counts each connection socket.io accepts by the transport
 * it opened on, and a long-polling one again when it upgrades to
 * WebSocket: one add in memory. The counts go to Valkey into the hour they
 * fell in, with the moment counting began, and OneUptime Health reads the
 * last day's, every App server's added up. Counts Valkey did not take are
 * kept for the next write; a read Valkey does not answer is null.
 */

// Valkey, as far as the counter uses it: hashes and strings that expire.
class FakeValkey implements RealtimeTransportsClient {
  public hashes: Map<string, Map<string, number>> = new Map();
  public strings: Map<string, string> = new Map();
  public expiries: Map<string, number> = new Map();
  public isDown: boolean = false;
  public pipelines: number = 0;

  public pipeline(): RealtimeTransportsPipeline {
    this.pipelines++;

    const commands: Array<() => unknown> = [];
    const pipeline: RealtimeTransportsPipeline = {
      hincrby: (key: string, field: string, increment: number): unknown => {
        commands.push((): unknown => {
          const hash: Map<string, number> =
            this.hashes.get(key) || new Map<string, number>();
          hash.set(field, (hash.get(field) || 0) + increment);
          this.hashes.set(key, hash);
          return hash.get(field);
        });
        return pipeline;
      },
      expire: (key: string, seconds: number): unknown => {
        commands.push((): unknown => {
          this.expiries.set(key, seconds);
          return 1;
        });
        return pipeline;
      },
      hgetall: (key: string): unknown => {
        commands.push((): unknown => {
          const value: Record<string, string> = {};

          for (const [field, count] of this.hashes.get(key) || []) {
            value[field] = String(count);
          }

          return value;
        });
        return pipeline;
      },
      set: (
        key: string,
        value: string,
        _expiry: "EX",
        seconds: number,
        _mode: "NX",
      ): unknown => {
        commands.push((): unknown => {
          if (this.strings.has(key)) {
            return null;
          }

          this.strings.set(key, value);
          this.expiries.set(key, seconds);
          return "OK";
        });
        return pipeline;
      },
      get: (key: string): unknown => {
        commands.push((): unknown => {
          return this.strings.get(key) ?? null;
        });
        return pipeline;
      },
      exec: async (): Promise<Array<[Error | null, unknown]> | null> => {
        if (this.isDown) {
          throw new Error("Connection is closed.");
        }

        return commands.map((command: () => unknown): [null, unknown] => {
          return [null, command()];
        });
      },
    };

    return pipeline;
  }
}

const HOUR: number = 60 * 60 * 1000;
const NOW: number = Date.UTC(2026, 11, 6, 10, 2, 30);

// A socket.io socket, as far as the counter reads it: the transport its engine.io connection opened on.
type FakeConnection = EventEmitter & { transport: { name: unknown } };

const socketOn: (
  transport: unknown,
) => RealtimeTransportsSocket & { conn: FakeConnection } = (
  transport: unknown,
): RealtimeTransportsSocket & { conn: FakeConnection } => {
  const conn: FakeConnection = Object.assign(new EventEmitter(), {
    transport: { name: transport },
  });

  return { conn: conn };
};

describe("an App server's count of which way live updates connect", () => {
  const counters: Array<RealtimeTransports> = [];

  const counterOn: (
    valkey: FakeValkey | null,
    now?: () => number,
    metric?: (transport: RealtimeTransport) => void,
  ) => RealtimeTransports = (
    valkey: FakeValkey | null,
    now: () => number = (): number => {
      return NOW;
    },
    metric: (transport: RealtimeTransport) => void = (): void => {
      // No metrics here.
    },
  ): RealtimeTransports => {
    const counter: RealtimeTransports = new RealtimeTransports(
      (): RealtimeTransportsClient | null => {
        return valkey;
      },
      now,
      metric,
    );
    counters.push(counter);
    return counter;
  };

  afterEach(() => {
    for (const counter of counters.splice(0)) {
      counter.stop();
    }
  });

  test("counts each connection socket.io accepts by the transport it opened on, and a long-polling one again when it upgrades", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const metrics: Array<RealtimeTransport> = [];
    const counter: RealtimeTransports = counterOn(
      valkey,
      undefined,
      (transport: RealtimeTransport): void => {
        metrics.push(transport);
      },
    );
    const server: EventEmitter = new EventEmitter();

    counter.watch(
      server as unknown as Parameters<RealtimeTransports["watch"]>[0],
    );

    const polling: ReturnType<typeof socketOn> = socketOn("polling");

    server.emit("connection", socketOn("websocket"));
    server.emit("connection", polling);
    server.emit("connection", socketOn("polling"));

    // Nothing is written per connection.
    expect(valkey.pipelines).toBe(0);

    polling.conn.emit("upgrade");
    // An upgrade counts once.
    polling.conn.emit("upgrade");

    await counter.flush();

    const key: string = RealtimeTransports.getWindowKey(NOW);

    expect(key).toBe(`realtime-transports-${Math.floor(NOW / HOUR)}`);
    expect(Object.fromEntries(valkey.hashes.get(key)!)).toEqual({
      websocket: 1,
      polling: 2,
      upgraded: 1,
    });
    // An hour's counts outlive the day read; when counting began, a week.
    expect(valkey.expiries.get(key)).toBe(26 * 60 * 60);
    expect(valkey.strings.get(REALTIME_TRANSPORTS_SINCE_KEY)).toBe(
      new Date(NOW).toISOString(),
    );
    expect(valkey.expiries.get(REALTIME_TRANSPORTS_SINCE_KEY)).toBe(
      7 * 24 * 60 * 60,
    );
    // And each is a point of the oneuptime.realtime.connection.count metric.
    expect(metrics).toEqual([
      RealtimeTransport.WebSocket,
      RealtimeTransport.Polling,
      RealtimeTransport.Polling,
      RealtimeTransport.Upgraded,
    ]);
  });

  test("a socket that says no transport, or one it does not know, counts nothing and throws nothing", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: RealtimeTransports = counterOn(valkey);

    counter.recordConnection({});
    counter.recordConnection({ conn: null });
    counter.recordConnection(socketOn("webtransport"));
    counter.recordConnection(null as unknown as RealtimeTransportsSocket);
    counter.watch(null);
    counter.watch({
      on: (): never => {
        throw new Error("not a server");
      },
    });

    await counter.flush();

    expect(valkey.pipelines).toBe(0);
  });

  test("counting began when the first count was written, and stays so while counts keep coming", async () => {
    const valkey: FakeValkey = new FakeValkey();
    let now: number = NOW;
    const counter: RealtimeTransports = counterOn(valkey, (): number => {
      return now;
    });

    counter.record(RealtimeTransport.Polling);
    await counter.flush();

    now = NOW + 3 * HOUR;
    counter.record(RealtimeTransport.Polling);
    await counter.flush();

    expect(valkey.strings.get(REALTIME_TRANSPORTS_SINCE_KEY)).toBe(
      new Date(NOW).toISOString(),
    );
    expect(
      Object.fromEntries(
        valkey.hashes.get(RealtimeTransports.getWindowKey(now))!,
      ),
    ).toEqual({ polling: 1 });
  });

  test("reads the last day's hours, every App server's added up, and how long they have counted", async () => {
    const valkey: FakeValkey = new FakeValkey();
    let now: number = NOW - 30 * HOUR;
    const first: RealtimeTransports = counterOn(valkey, (): number => {
      return now;
    });
    const second: RealtimeTransports = counterOn(valkey, (): number => {
      return now;
    });

    // 30 hours ago: outside the day read.
    first.record(RealtimeTransport.WebSocket);
    await first.flush();

    now = NOW - 5 * HOUR;
    first.record(RealtimeTransport.Polling);
    first.record(RealtimeTransport.Polling);
    await first.flush();

    now = NOW;
    second.record(RealtimeTransport.Polling);
    second.record(RealtimeTransport.Polling);
    second.record(RealtimeTransport.Polling);

    // A read writes what this server counted first.
    expect(await second.read()).toEqual({
      windowHours: 24,
      websocket: 0,
      polling: 5,
      upgraded: 0,
      countingSince: new Date(NOW - 30 * HOUR).toISOString(),
      countedHours: 30,
    });
  });

  test("counts Valkey did not take are kept for the next write, and a read it does not answer is null, never none", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: RealtimeTransports = counterOn(valkey);

    valkey.isDown = true;
    counter.record(RealtimeTransport.Polling);
    counter.record(RealtimeTransport.Polling);

    await counter.flush();

    expect(await counter.read()).toBeNull();
    expect(await counterOn(null).read()).toBeNull();

    valkey.isDown = false;
    await counter.flush();

    expect(
      Object.fromEntries(
        valkey.hashes.get(RealtimeTransports.getWindowKey(NOW))!,
      ),
    ).toEqual({ polling: 2 });
  });
});
