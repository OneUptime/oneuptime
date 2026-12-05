import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  TWILIO_CALLBACK_ACCEPTED_REWRITE_MS,
  TWILIO_CALLBACK_HEALTH_FLUSH_EVERY_MS,
  TWILIO_CALLBACK_REFUSALS_WINDOW_MS,
  TwilioCallbackHealthClient,
  TwilioCallbackHealthCounter,
  TwilioCallbackHealthPipeline,
  TwilioCallbackKind,
} from "../../../Server/Utils/TwilioCallbackHealth";
import {
  MAX_TWILIO_CALLBACK_REASON_LENGTH,
  TwilioCallbackKey,
  TwilioCallbackKindReading,
} from "../../../Types/InstallationHealth/TwilioCallbacks";

/*
 * TWILIO'S CALLBACKS, COUNTED FOR ONEUPTIME HEALTH (#12940).
 *
 * Each refused callback is one add in memory, by kind, with when and why;
 * each accepted one notes when, at most once a minute. At most every
 * TWILIO_CALLBACK_HEALTH_FLUSH_EVERY_MS the counts go to Valkey: the
 * refusals into the hour they fell in, which every App server adds to, and
 * each kind's last refusal and acceptance. A day of hours is read back.
 * What Valkey did not take is kept for the next write; a read Valkey does
 * not answer is null, never "none".
 */

// Valkey, as far as the counter uses it: hashes that expire.
class FakeValkey implements TwilioCallbackHealthClient {
  public hashes: Map<string, Map<string, string>> = new Map();
  public expiries: Map<string, number> = new Map();
  public isDown: boolean = false;
  public pipelines: number = 0;

  private hashOf(key: string): Map<string, string> {
    const hash: Map<string, string> =
      this.hashes.get(key) || new Map<string, string>();
    this.hashes.set(key, hash);
    return hash;
  }

  public pipeline(): TwilioCallbackHealthPipeline {
    this.pipelines++;

    const commands: Array<() => unknown> = [];
    const pipeline: TwilioCallbackHealthPipeline = {
      hincrby: (key: string, field: string, increment: number): unknown => {
        commands.push((): unknown => {
          const hash: Map<string, string> = this.hashOf(key);
          const count: number = Number(hash.get(field) || 0) + increment;
          hash.set(field, String(count));
          return count;
        });
        return pipeline;
      },
      hset: (key: string, field: string, value: string): unknown => {
        commands.push((): unknown => {
          this.hashOf(key).set(field, value);
          return 1;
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
          return Object.fromEntries(this.hashes.get(key) || new Map());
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
const HOUR_MS: number = 60 * 60 * 1000;

const REASON: string =
  "Its X-Twilio-Signature does not match the one Twilio account AC…1111 makes for https://oneuptime.example.com/notification/sms/status-callback/65f0/…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.";

const readingOf: (
  readings: Array<TwilioCallbackKindReading> | null,
  key: TwilioCallbackKey,
) => TwilioCallbackKindReading | undefined = (
  readings: Array<TwilioCallbackKindReading> | null,
  key: TwilioCallbackKey,
): TwilioCallbackKindReading | undefined => {
  return (readings || []).find(
    (reading: TwilioCallbackKindReading): boolean => {
      return reading.kind === key;
    },
  );
};

describe("Twilio's callbacks, counted by every App server", () => {
  const counters: Array<TwilioCallbackHealthCounter> = [];

  const counterOn: (
    valkey: FakeValkey | null,
    now?: () => number,
  ) => TwilioCallbackHealthCounter = (
    valkey: FakeValkey | null,
    now: () => number = (): number => {
      return NOW;
    },
  ): TwilioCallbackHealthCounter => {
    const counter: TwilioCallbackHealthCounter =
      new TwilioCallbackHealthCounter((): TwilioCallbackHealthClient | null => {
        return valkey;
      }, now);
    counters.push(counter);
    return counter;
  };

  afterEach(() => {
    for (const counter of counters.splice(0)) {
      counter.clear();
    }

    jest.useRealTimers();
  });

  test("a refusal is counted by kind into its hour, with its time and why", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: TwilioCallbackHealthCounter = counterOn(valkey);

    counter.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });
    counter.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });
    counter.recordRefused({
      kind: TwilioCallbackKind.SmsStatus,
      reason: "It carries no X-Twilio-Signature header.",
    });

    expect(counter.getPendingCount()).toBe(3);
    // Nothing is written per refusal.
    expect(valkey.pipelines).toBe(0);

    await counter.flush();

    const key: string = TwilioCallbackHealthCounter.getWindowKey(NOW);

    expect(key).toBe(
      `twilio-callbacks-refused-${Math.floor(NOW / TWILIO_CALLBACK_REFUSALS_WINDOW_MS)}`,
    );
    expect(Object.fromEntries(valkey.hashes.get(key)!)).toEqual({
      keypad: "2",
      "sms-status": "1",
    });
    expect(
      Object.fromEntries(valkey.hashes.get("twilio-callbacks-last")!),
    ).toEqual({
      "keypad:refusedAt": String(NOW),
      "keypad:reason": REASON,
      "sms-status:refusedAt": String(NOW),
      "sms-status:reason": "It carries no X-Twilio-Signature header.",
    });
    // Kept for two days: a day is read.
    expect(valkey.expiries.get(key)).toBe(2 * 24 * 60 * 60);
    expect(valkey.expiries.get("twilio-callbacks-last")).toBe(2 * 24 * 60 * 60);
    expect(counter.getPendingCount()).toBe(0);
  });

  test("writes at most once every flush interval, whatever the rate", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey();
    const counter: TwilioCallbackHealthCounter = counterOn(valkey);

    for (let i: number = 0; i < 5000; i++) {
      counter.recordRefused({
        kind: TwilioCallbackKind.CallStatus,
        reason: REASON,
      });
    }

    expect(valkey.pipelines).toBe(0);

    jest.advanceTimersByTime(TWILIO_CALLBACK_HEALTH_FLUSH_EVERY_MS);
    await Promise.resolve();
    await Promise.resolve();

    expect(valkey.pipelines).toBe(1);
    expect(
      valkey.hashes
        .get(TwilioCallbackHealthCounter.getWindowKey(NOW))!
        .get("call-status"),
    ).toBe("5000");
  });

  test("an acceptance is noted at most once a minute by a server", async () => {
    let now: number = NOW;
    const valkey: FakeValkey = new FakeValkey();
    const counter: TwilioCallbackHealthCounter = counterOn(
      valkey,
      (): number => {
        return now;
      },
    );

    counter.recordAccepted(TwilioCallbackKind.SmsStatus);
    await counter.flush();

    now = NOW + 1000;
    counter.recordAccepted(TwilioCallbackKind.SmsStatus);
    await counter.flush();

    // The second, a second later, is not written.
    expect(valkey.pipelines).toBe(1);
    expect(
      valkey.hashes.get("twilio-callbacks-last")!.get("sms-status:acceptedAt"),
    ).toBe(String(NOW));

    now = NOW + TWILIO_CALLBACK_ACCEPTED_REWRITE_MS;
    counter.recordAccepted(TwilioCallbackKind.SmsStatus);
    await counter.flush();

    expect(
      valkey.hashes.get("twilio-callbacks-last")!.get("sms-status:acceptedAt"),
    ).toBe(String(NOW + TWILIO_CALLBACK_ACCEPTED_REWRITE_MS));
  });

  test("reads every App server's refusals of the last day, and leaves out older ones", async () => {
    const valkey: FakeValkey = new FakeValkey();

    // Another App server, 20 hours ago; this one, now; and one two days ago.
    const other: TwilioCallbackHealthCounter = counterOn(valkey, (): number => {
      return NOW - 20 * HOUR_MS;
    });
    const old: TwilioCallbackHealthCounter = counterOn(valkey, (): number => {
      return NOW - 48 * HOUR_MS;
    });
    const self: TwilioCallbackHealthCounter = counterOn(valkey);

    for (let i: number = 0; i < 12; i++) {
      other.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: "old" });
    }

    for (let i: number = 0; i < 500; i++) {
      old.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: "older" });
    }

    await old.flush();
    await other.flush();

    self.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });
    self.recordAccepted(TwilioCallbackKind.CallStatus);

    // What this server has not written yet is read too.
    const readings: Array<TwilioCallbackKindReading> | null = await self.read();

    expect(
      readings!.map((reading: TwilioCallbackKindReading): string => {
        return reading.kind;
      }),
    ).toEqual([
      "keypad",
      "call-status",
      "call-answering-machine",
      "sms-status",
    ]);
    expect(readingOf(readings, TwilioCallbackKey.Keypad)).toEqual({
      kind: TwilioCallbackKey.Keypad,
      refused: 13,
      lastRefusedAt: new Date(NOW).toISOString(),
      lastRefusalReason: REASON,
      lastAcceptedAt: null,
    });
    expect(readingOf(readings, TwilioCallbackKey.CallStatus)).toEqual({
      kind: TwilioCallbackKey.CallStatus,
      refused: 0,
      lastRefusedAt: null,
      lastRefusalReason: null,
      lastAcceptedAt: new Date(NOW).toISOString(),
    });
  });

  test("what Valkey did not take is kept for the next write", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: TwilioCallbackHealthCounter = counterOn(valkey);

    valkey.isDown = true;
    counter.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });
    counter.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });
    counter.recordAccepted(TwilioCallbackKind.CallStatus);

    await counter.flush();

    expect(counter.getPendingCount()).toBe(2);

    valkey.isDown = false;
    counter.recordRefused({ kind: TwilioCallbackKind.Keypad, reason: REASON });

    await counter.flush();

    expect(counter.getPendingCount()).toBe(0);
    expect(
      valkey.hashes
        .get(TwilioCallbackHealthCounter.getWindowKey(NOW))!
        .get("keypad"),
    ).toBe("3");
    expect(
      valkey.hashes.get("twilio-callbacks-last")!.get("call-status:acceptedAt"),
    ).toBe(String(NOW));
  });

  test("a read Valkey does not answer is null, never none", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const down: TwilioCallbackHealthCounter = counterOn(valkey);

    valkey.isDown = true;

    expect(await down.read()).toBeNull();
    expect(await counterOn(null).read()).toBeNull();
  });

  test("a reason is kept on one line and cut to its longest; none is said so", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const counter: TwilioCallbackHealthCounter = counterOn(valkey);

    counter.recordRefused({
      kind: TwilioCallbackKind.CallAnsweringMachine,
      reason: `Its X-Twilio-Signature\n${"x".repeat(2000)}`,
    });
    counter.recordRefused({ kind: TwilioCallbackKind.SmsStatus, reason: "" });

    const readings: Array<TwilioCallbackKindReading> | null =
      await counter.read();
    const reason: string = readingOf(
      readings,
      TwilioCallbackKey.CallAnsweringMachine,
    )!.lastRefusalReason!;

    expect(reason.length).toBe(MAX_TWILIO_CALLBACK_REASON_LENGTH);
    expect(reason.startsWith("Its X-Twilio-Signature x")).toBe(true);
    expect(
      readingOf(readings, TwilioCallbackKey.SmsStatus)!.lastRefusalReason,
    ).toBe("Unknown reason.");
  });

  test("a kind it does not know is not counted, and nothing throws", () => {
    const counter: TwilioCallbackHealthCounter = counterOn(new FakeValkey());

    expect(() => {
      counter.recordRefused({
        kind: "fax callback" as TwilioCallbackKind,
        reason: REASON,
      });
      counter.recordAccepted("fax callback" as TwilioCallbackKind);
    }).not.toThrow();
    expect(counter.getPendingCount()).toBe(0);
  });
});
