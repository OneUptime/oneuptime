import Redis from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import ProbeDevicePollRate, {
  PROBE_DEVICE_POLL_RATE_TTL_SECONDS,
} from "../../../../Server/Utils/Probe/ProbeDevicePollRate";
import ObjectID from "../../../../Types/ObjectID";
import {
  MIN_MINUTES_COUNTED,
  MINUTES_COUNTED,
} from "../../../../Types/Probe/ProbeDevicePollCapacity";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * HOW MANY NETWORK DEVICES A PROBE POLLS A MINUTE (OneUptime issue #11880).
 *
 * A behind probe claims only as many devices as it has room to poll, as its
 * polls end, so the devices its copies claim a minute are the devices it
 * polls a minute. Every claim adds to the probe's count for its minute, in
 * Valkey, and the rate is read over the whole minutes since the probe fell
 * behind. A fake Valkey stands in for the real one.
 */

class FakeRedis {
  public values: Map<string, number> = new Map();
  public ttls: Map<string, number> = new Map();
  public failWith: Error | null = null;
  public mgetCalls: Array<Array<string>> = [];

  public multi(): {
    incrby: (key: string, by: number) => unknown;
    expire: (key: string, seconds: number) => unknown;
    exec: () => Promise<Array<[Error | null, unknown]>>;
  } {
    const commands: Array<() => void> = [];
    const chain: {
      incrby: (key: string, by: number) => unknown;
      expire: (key: string, seconds: number) => unknown;
      exec: () => Promise<Array<[Error | null, unknown]>>;
    } = {
      incrby: (key: string, by: number) => {
        commands.push(() => {
          this.values.set(key, (this.values.get(key) || 0) + by);
        });
        return chain;
      },
      expire: (key: string, seconds: number) => {
        commands.push(() => {
          this.ttls.set(key, seconds);
        });
        return chain;
      },
      exec: async () => {
        if (this.failWith) {
          throw this.failWith;
        }
        commands.forEach((command: () => void) => {
          return command();
        });
        return [];
      },
    };
    return chain;
  }

  public async mget(keys: Array<string>): Promise<Array<string | null>> {
    this.mgetCalls.push(keys);

    if (this.failWith) {
      throw this.failWith;
    }

    return keys.map((key: string) => {
      const value: number | undefined = this.values.get(key);
      return value === undefined ? null : String(value);
    });
  }
}

const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

// 12:00:30 on 3 December 2026: half a minute into its minute.
const NOW: Date = new Date("2026-12-03T12:00:30.000Z");
const NOW_MINUTE: number = Math.floor(NOW.getTime() / 60_000);

function minuteAgo(minutes: number): Date {
  return new Date((NOW_MINUTE - minutes) * 60_000 + 15_000);
}

let redis: FakeRedis;

beforeEach(() => {
  redis = new FakeRedis();
  jest.spyOn(Redis, "getClient").mockReturnValue(redis as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function claim(
  minutesAgo: number,
  count: number,
  probeId: ObjectID = PROBE_ID,
): Promise<void> {
  await ProbeDevicePollRate.recordClaimed({
    probeId: probeId,
    count: count,
    at: minuteAgo(minutesAgo),
  });
}

describe("counting the devices a probe claims", () => {
  test("each claim adds its devices to the probe's count for its minute, kept for twice the minutes read", async () => {
    await claim(1, 12);
    await claim(1, 13);
    await claim(2, 25);

    expect(
      redis.values.get(ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - 1)),
    ).toBe(25);
    expect(
      redis.values.get(ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - 2)),
    ).toBe(25);
    expect(
      redis.ttls.get(ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - 1)),
    ).toBe(PROBE_DEVICE_POLL_RATE_TTL_SECONDS);
    expect(PROBE_DEVICE_POLL_RATE_TTL_SECONDS).toBe(MINUTES_COUNTED * 2 * 60);
  });

  test("a probe's copies add to one count, and another probe's to its own", async () => {
    // Five copies of the probe, each claiming 12 in the same minute.
    for (let copy: number = 0; copy < 5; copy++) {
      await claim(1, 12);
    }
    await claim(1, 7, OTHER_PROBE_ID);

    expect(
      redis.values.get(ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - 1)),
    ).toBe(60);
    expect(
      redis.values.get(
        ProbeDevicePollRate.getKey(OTHER_PROBE_ID, NOW_MINUTE - 1),
      ),
    ).toBe(7);
  });

  test("a claim of nothing counts nothing", async () => {
    await claim(1, 0);
    await claim(1, -3);
    await claim(1, Number.NaN);

    expect(redis.values.size).toBe(0);
  });

  test("without Valkey nothing is counted, and the claim never fails", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    await expect(claim(1, 12)).resolves.toBeUndefined();

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    await expect(claim(1, 12)).resolves.toBeUndefined();

    expect(redis.values.size).toBe(0);
  });

  test("a count Valkey refuses is never thrown", async () => {
    redis.failWith = new Error("READONLY You can't write against a replica");

    await expect(claim(1, 12)).resolves.toBeUndefined();
    expect(logger.debug).toHaveBeenCalled();
  });
});

describe("how many devices a probe polls a minute", () => {
  test("over the last ten whole minutes since it fell behind, not the minute still running", async () => {
    for (let minutesAgo: number = 1; minutesAgo <= 20; minutesAgo++) {
      await claim(minutesAgo, minutesAgo <= MINUTES_COUNTED ? 200 : 9999);
    }
    // The minute still running is part of a minute.
    await claim(0, 9999);

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBe(200);

    expect(redis.mgetCalls[0]).toHaveLength(MINUTES_COUNTED);
    expect(redis.mgetCalls[0]![0]).toBe(
      ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - MINUTES_COUNTED),
    );
    expect(redis.mgetCalls[0]![MINUTES_COUNTED - 1]).toBe(
      ProbeDevicePollRate.getKey(PROBE_ID, NOW_MINUTE - 1),
    );
  });

  test("only the whole minutes after the one it fell behind in: before, it polled only what was due", async () => {
    // Fell behind 5 minutes ago; before that it polled 40 a minute, on time.
    await claim(6, 40);
    await claim(5, 90);
    for (const minutesAgo of [4, 3, 2, 1]) {
      await claim(minutesAgo, 180 + minutesAgo * 10);
    }

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(5),
        now: NOW,
      }),
    ).toBe((220 + 210 + 200 + 190) / 4);
  });

  test(`nothing until ${MIN_MINUTES_COUNTED} whole minutes have been counted since it fell behind`, async () => {
    for (const minutesAgo of [3, 2, 1]) {
      await claim(minutesAgo, 100);
    }

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(3),
        now: NOW,
      }),
    ).toBeNull();
    // It asks Valkey nothing it could not use.
    expect(redis.mgetCalls).toHaveLength(0);

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(4),
        now: NOW,
      }),
    ).toBe(100);
  });

  test("minutes before the first one counted are not counted: OneUptime had not started counting", async () => {
    await claim(2, 120);
    await claim(1, 120);

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBeNull();

    await claim(3, 150);

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBe(130);
  });

  test("a minute without a claim after the first one counted is a minute it polled nothing in", async () => {
    await claim(4, 300);
    await claim(2, 300);
    await claim(1, 300);

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBe(225);
  });

  test("nothing counted, no Valkey, or a read Valkey refuses: not known", async () => {
    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBeNull();

    for (let minutesAgo: number = 1; minutesAgo <= 5; minutesAgo++) {
      await claim(minutesAgo, 100);
    }

    redis.failWith = new Error(
      "LOADING Redis is loading the dataset in memory",
    );
    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBeNull();

    redis.failWith = null;
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBeNull();
  });

  test("another probe's claims are never its own", async () => {
    for (let minutesAgo: number = 1; minutesAgo <= 5; minutesAgo++) {
      await claim(minutesAgo, 100, OTHER_PROBE_ID);
    }

    expect(
      await ProbeDevicePollRate.getPollsPerMinute({
        probeId: PROBE_ID,
        since: minuteAgo(60),
        now: NOW,
      }),
    ).toBeNull();
  });
});
