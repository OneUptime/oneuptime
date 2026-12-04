import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { EventEmitter } from "events";
import {
  REALTIME_CONNECTION_ERRORS_FLUSH_EVERY_MS,
  REALTIME_CONNECTION_ERRORS_WINDOW_MS,
  RealtimeConnectionErrors,
  RealtimeConnectionErrorsClient,
  RealtimeConnectionErrorsPipeline,
} from "../../../../Server/Utils/Realtime/RealtimeConnectionErrors";
import {
  RealtimeConnectionErrorCounts,
  RealtimeConnectionErrorKind,
} from "../../../../Types/Realtime/RealtimeConnectionErrors";

/*
 * THE LIVE UPDATES CONNECTIONS AN APP SERVER REFUSED, COUNTED (#12776).
 *
 * Each refused connection is one add in memory; at most every
 * REALTIME_CONNECTION_ERRORS_FLUSH_EVERY_MS the counts go to Valkey, into
 * the five-minute window they fell in, which every App server adds to. The
 * doctor reads the last hour's windows. Counts Valkey did not take are kept
 * for the next write; a read Valkey does not answer is null, never "none".
 */

// Valkey, as far as the counter uses it: hashes that expire.
class FakeValkey implements RealtimeConnectionErrorsClient {
  public hashes: Map<string, Map<string, number>> = new Map();
  public expiries: Map<string, number> = new Map();
  public isDown: boolean = false;
  public pipelines: number = 0;

  public pipeline(): RealtimeConnectionErrorsPipeline {
    this.pipelines++;

    const commands: Array<() => unknown> = [];
    const pipeline: RealtimeConnectionErrorsPipeline = {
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
          const hash: Map<string, number> | undefined = this.hashes.get(key);
          const value: Record<string, string> = {};

          for (const [field, count] of hash || []) {
            value[field] = String(count);
          }

          return value;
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

const NOW: number = Date.UTC(2026, 11, 4, 10, 2, 30);

const refusal: (code: number, name?: string) => unknown = (
  code: number,
  name?: string,
): unknown => {
  return { code, message: "refused", context: name ? { name } : {} };
};

describe("an App server's count of refused live updates connections", () => {
  const counters: Array<RealtimeConnectionErrors> = [];

  const counterOn: (
    valkey: FakeValkey | null,
    now?: () => number,
  ) => RealtimeConnectionErrors = (
    valkey: FakeValkey | null,
    now: () => number = (): number => {
      return NOW;
    },
  ): RealtimeConnectionErrors => {
    const counter: RealtimeConnectionErrors = new RealtimeConnectionErrors(
      (): RealtimeConnectionErrorsClient | null => {
        return valkey;
      },
      now,
    );
    counters.push(counter);
    return counter;
  };

  afterEach(() => {
    for (const counter of counters.splice(0)) {
      counter.stop();
    }

    jest.useRealTimers();
  });

  test("counts what an engine.io server refuses, by why, from its connection_error event", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: RealtimeConnectionErrors = counterOn(valkey);
    const engine: EventEmitter = new EventEmitter();

    counter.watch(engine);

    engine.emit("connection_error", refusal(3, "TRANSPORT_HANDSHAKE_ERROR"));
    engine.emit("connection_error", refusal(3, "TRANSPORT_HANDSHAKE_ERROR"));
    engine.emit("connection_error", refusal(1));

    expect(counter.getPendingCount()).toBe(3);
    // Nothing is written per refusal.
    expect(valkey.pipelines).toBe(0);

    await counter.flush();

    const key: string = RealtimeConnectionErrors.getWindowKey(NOW);

    expect(key).toBe(
      `realtime-connection-errors-${Math.floor(NOW / REALTIME_CONNECTION_ERRORS_WINDOW_MS)}`,
    );
    expect(Object.fromEntries(valkey.hashes.get(key)!)).toEqual({
      [RealtimeConnectionErrorKind.UpgradeNotForwarded]: 2,
      [RealtimeConnectionErrorKind.UnknownSession]: 1,
    });
    // A window outlives the hour read: two hours.
    expect(valkey.expiries.get(key)).toBe(2 * 60 * 60);
    expect(counter.getPendingCount()).toBe(0);
  });

  test("writes at most once every flush interval, whatever the rate", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey();
    const counter: RealtimeConnectionErrors = counterOn(valkey);

    for (let i: number = 0; i < 5000; i++) {
      counter.record(refusal(1));
    }

    expect(valkey.pipelines).toBe(0);

    jest.advanceTimersByTime(REALTIME_CONNECTION_ERRORS_FLUSH_EVERY_MS);
    await Promise.resolve();
    await Promise.resolve();

    expect(valkey.pipelines).toBe(1);
    expect(
      valkey.hashes
        .get(RealtimeConnectionErrors.getWindowKey(NOW))!
        .get(RealtimeConnectionErrorKind.UnknownSession),
    ).toBe(5000);
  });

  test("adds every App server's windows of the last hour, and leaves out older ones", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const window: number = REALTIME_CONNECTION_ERRORS_WINDOW_MS;

    // Another App server, 20 minutes ago; this one, now; and one long ago.
    const other: RealtimeConnectionErrors = counterOn(valkey, (): number => {
      return NOW - 4 * window;
    });
    const old: RealtimeConnectionErrors = counterOn(valkey, (): number => {
      return NOW - 13 * window;
    });
    const self: RealtimeConnectionErrors = counterOn(valkey);

    for (let i: number = 0; i < 80; i++) {
      other.record(refusal(3, "TRANSPORT_HANDSHAKE_ERROR"));
    }

    for (let i: number = 0; i < 500; i++) {
      old.record(refusal(1));
    }

    await other.flush();
    await old.flush();

    for (let i: number = 0; i < 30; i++) {
      self.record(refusal(3, "TRANSPORT_HANDSHAKE_ERROR"));
    }

    // What this server has not written yet is read too.
    const counts: RealtimeConnectionErrorCounts | null = await self.read();

    expect(counts).toEqual({
      windowMinutes: 60,
      total: 110,
      byKind: { [RealtimeConnectionErrorKind.UpgradeNotForwarded]: 110 },
    });
  });

  test("counts Valkey did not take are kept for the next write", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: RealtimeConnectionErrors = counterOn(valkey);

    valkey.isDown = true;
    counter.record(refusal(0));
    counter.record(refusal(0));

    await counter.flush();

    expect(counter.getPendingCount()).toBe(2);

    valkey.isDown = false;
    counter.record(refusal(0));

    await counter.flush();

    expect(counter.getPendingCount()).toBe(0);
    expect(
      valkey.hashes
        .get(RealtimeConnectionErrors.getWindowKey(NOW))!
        .get(RealtimeConnectionErrorKind.UnknownTransport),
    ).toBe(3);
  });

  test("a read Valkey does not answer is null, never none", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const down: RealtimeConnectionErrors = counterOn(valkey);

    valkey.isDown = true;

    expect(await down.read()).toBeNull();
    expect(await counterOn(null).read()).toBeNull();
  });

  test("an engine that cannot be watched, or no engine, never throws", () => {
    const counter: RealtimeConnectionErrors = counterOn(new FakeValkey());

    expect(() => {
      counter.watch(null);
      counter.watch({
        on: (): unknown => {
          throw new Error("no events here");
        },
      });
    }).not.toThrow();
  });
});
