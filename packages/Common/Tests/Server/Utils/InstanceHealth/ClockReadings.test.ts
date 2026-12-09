import {
  ClockReader,
  DEFAULT_CLOCK_READERS,
  readClock,
  readClockReadings,
} from "../../../../Server/Utils/InstanceHealth/ClockReadings";
import JobDataRedis from "../../../../Server/Infrastructure/JobDataRedis";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import {
  ClockReading,
  ClockSource,
} from "../../../../Types/InstallationHealth/ClockSkew";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * EACH DATASTORE'S CLOCK AGAINST THE APP'S (#12781): one query each, all at
 * once, timed and taken to be read halfway through its round trip, and
 * given up after a second. One not connected, or that does not answer, is
 * left out - never taken for a clock that agrees.
 */

const APP_NOW: number = Date.parse("2026-12-04T10:00:00Z");

// The app's clock: each call moves it on by `stepMs`, as a read's round trip does.
function appClock(stepMs: number): () => number {
  let now: number = APP_NOW;

  return (): number => {
    const current: number = now;
    now += stepMs;
    return current;
  };
}

function answering(ms: number | null): ClockReader {
  return async (): Promise<number | null> => {
    return ms;
  };
}

const NOT_CONNECTED: Record<ClockSource, ClockReader> = {
  [ClockSource.Postgres]: answering(null),
  [ClockSource.Clickhouse]: answering(null),
  [ClockSource.Valkey]: answering(null),
  [ClockSource.QueueValkey]: answering(null),
};

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("one datastore's clock", () => {
  test("is taken to be read halfway through the round trip", async () => {
    // Sent at APP_NOW, answered 10 ms later: PostgreSQL said APP_NOW + 5 - 45 s.
    expect(
      await readClock({
        source: ClockSource.Postgres,
        read: answering(APP_NOW + 5 - 45_000),
        now: appClock(10),
        timeoutMs: 1000,
      }),
    ).toEqual({
      source: ClockSource.Postgres,
      offsetMs: -45_000,
      roundTripMs: 10,
    });
  });

  test("not connected, it is left out", async () => {
    expect(
      await readClock({
        source: ClockSource.Clickhouse,
        read: answering(null),
        now: appClock(1),
        timeoutMs: 1000,
      }),
    ).toBeNull();
  });

  test("a read that fails is left out, and logged", async () => {
    expect(
      await readClock({
        source: ClockSource.Valkey,
        read: async (): Promise<number | null> => {
          throw new Error("Connection is closed.");
        },
        now: appClock(1),
        timeoutMs: 1000,
      }),
    ).toBeNull();
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read Valkey's clock, so it is not compared.",
    );
  });

  test("a read that does not answer in time is given up, and left out", async () => {
    const started: number = Date.now();

    expect(
      await readClock({
        source: ClockSource.Clickhouse,
        read: (): Promise<number | null> => {
          return new Promise<number | null>(() => {
            // Never answers.
          });
        },
        now: appClock(1),
        timeoutMs: 20,
      }),
    ).toBeNull();
    expect(Date.now() - started).toBeLessThan(1000);
  });
});

describe("every datastore's clock", () => {
  test("is read all at once, not one after another", async () => {
    const started: Array<ClockSource> = [];
    const answers: Array<() => void> = [];
    const waiting: (source: ClockSource) => ClockReader = (
      source: ClockSource,
    ): ClockReader => {
      return (): Promise<number | null> => {
        started.push(source);

        return new Promise<number | null>(
          (resolve: (value: number | null) => void): void => {
            answers.push((): void => {
              resolve(APP_NOW);
            });
          },
        );
      };
    };

    const reading: Promise<Array<ClockReading>> = readClockReadings({
      readers: {
        [ClockSource.Postgres]: waiting(ClockSource.Postgres),
        [ClockSource.Clickhouse]: waiting(ClockSource.Clickhouse),
        [ClockSource.Valkey]: waiting(ClockSource.Valkey),
        [ClockSource.QueueValkey]: waiting(ClockSource.QueueValkey),
      },
      now: appClock(0),
    });

    await Promise.resolve();

    // Every read is under way before any has answered.
    expect(started.sort()).toEqual(
      [
        ClockSource.Clickhouse,
        ClockSource.Postgres,
        ClockSource.QueueValkey,
        ClockSource.Valkey,
      ].sort(),
    );

    answers.forEach((answer: () => void): void => {
      answer();
    });

    expect(await reading).toHaveLength(4);
  });

  test("only the datastores asked for are read", async () => {
    const read: Array<ClockSource> = [];
    const reading: (source: ClockSource) => ClockReader = (
      source: ClockSource,
    ): ClockReader => {
      return async (): Promise<number | null> => {
        read.push(source);
        return APP_NOW;
      };
    };

    expect(
      await readClockReadings({
        sources: [ClockSource.Postgres, ClockSource.Valkey],
        readers: {
          [ClockSource.Postgres]: reading(ClockSource.Postgres),
          [ClockSource.Clickhouse]: reading(ClockSource.Clickhouse),
          [ClockSource.Valkey]: reading(ClockSource.Valkey),
          [ClockSource.QueueValkey]: reading(ClockSource.QueueValkey),
        },
        now: appClock(0),
      }),
    ).toEqual([
      { source: ClockSource.Postgres, offsetMs: 0, roundTripMs: 0 },
      { source: ClockSource.Valkey, offsetMs: 0, roundTripMs: 0 },
    ]);
    expect(read.sort()).toEqual(
      [ClockSource.Postgres, ClockSource.Valkey].sort(),
    );
  });

  test("only those connected that answered are compared", async () => {
    expect(
      await readClockReadings({
        readers: {
          ...NOT_CONNECTED,
          [ClockSource.Valkey]: answering(APP_NOW + 2),
        },
        now: appClock(0),
      }),
    ).toEqual([{ source: ClockSource.Valkey, offsetMs: 2, roundTripMs: 0 }]);
  });
});

describe("Valkey's TIME", () => {
  test("is its seconds and microseconds", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      time: async (): Promise<Array<string>> => {
        return ["1796378400", "123456"];
      },
    } as unknown as ClientType);

    expect(await DEFAULT_CLOCK_READERS[ClockSource.Valkey]()).toBe(
      1_796_378_400_123,
    );
  });

  test("the queue Valkey's is read only when it is separate", async () => {
    jest.spyOn(JobDataRedis, "isQueueValkeySeparate").mockReturnValue(false);

    expect(await DEFAULT_CLOCK_READERS[ClockSource.QueueValkey]()).toBeNull();
  });
});
