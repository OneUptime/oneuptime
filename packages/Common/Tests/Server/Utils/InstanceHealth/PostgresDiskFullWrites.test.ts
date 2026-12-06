import PostgresDiskFullWrites, {
  DISK_FULL_WRITE_WINDOW_MS,
  POSTGRES_DISK_FULL_WRITE_KEY,
  RECORD_INTERVAL_MS,
} from "../../../../Server/Utils/InstanceHealth/PostgresDiskFullWrites";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import PostgresQueryLogger from "../../../../Server/Infrastructure/Postgres/PostgresQueryLogger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * THE LAST WRITE POSTGRESQL REFUSED FOR ITS DISK, FOR ONEUPTIME HEALTH TO
 * SAY (#12766).
 *
 * A full disk refuses writes before it stops PostgreSQL, and a PostgreSQL
 * that stopped says only that nothing listens. A process whose statement
 * PostgreSQL refused for its disk keeps when, and the error, in one Valkey
 * key every pod's doctor reads.
 */

interface FakeValkey {
  set: Mock<(...args: Array<unknown>) => Promise<string>>;
  get: Mock<(key: string) => Promise<string | null>>;
}

let valkey: FakeValkey;
let stored: string | null;

const NOW: number = Date.parse("2026-12-05T10:00:00Z");

// What node-postgres throws, as TypeORM hands it on.
function postgresError(code: string, message: string): Error {
  return Object.assign(new Error(message), { code: code });
}

const DISK_FULL: Error = postgresError(
  "53100",
  'could not extend file "base/16384/2619": No space left on device',
);

beforeEach(() => {
  stored = null;
  valkey = {
    set: jest.fn(async (...args: Array<unknown>): Promise<string> => {
      stored = String(args[1]);
      return "OK";
    }),
    get: jest.fn(async (): Promise<string | null> => {
      return stored;
    }),
  };
  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(valkey as unknown as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  PostgresDiskFullWrites.reset();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("keeping a write PostgreSQL refused for its disk", () => {
  test("SQLSTATE 53100: kept for every pod, with when and the error, for ten minutes", async () => {
    PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW });

    expect(valkey.set).toHaveBeenCalledTimes(1);
    expect(valkey.set.mock.calls[0]).toEqual([
      POSTGRES_DISK_FULL_WRITE_KEY,
      expect.any(String),
      "PX",
      DISK_FULL_WRITE_WINDOW_MS,
    ]);
    expect(DISK_FULL_WRITE_WINDOW_MS).toBe(10 * 60 * 1000);
    expect(await PostgresDiskFullWrites.read(NOW + 60 * 1000)).toEqual({
      at: "2026-12-05T10:00:00.000Z",
      error: 'could not extend file "base/16384/2619": No space left on device',
    });
  });

  test("a disk full without the code, by its words, is kept too", () => {
    PostgresDiskFullWrites.record({
      error: new Error("could not write to file: No space left on device"),
      nowMs: NOW,
    });

    expect(valkey.set).toHaveBeenCalledTimes(1);
  });

  test("any other error keeps nothing", () => {
    PostgresDiskFullWrites.record({
      error: postgresError("23505", "duplicate key value"),
      nowMs: NOW,
    });
    PostgresDiskFullWrites.record({
      error: postgresError("57014", "canceling statement due to timeout"),
      nowMs: NOW,
    });

    expect(valkey.set).not.toHaveBeenCalled();
  });

  test("once every ten seconds at most, however many writes are refused", () => {
    PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW });
    PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW + 1000 });
    PostgresDiskFullWrites.record({
      error: DISK_FULL,
      nowMs: NOW + RECORD_INTERVAL_MS,
    });

    expect(valkey.set).toHaveBeenCalledTimes(2);
  });

  test("never throws, and never waits: Valkey away or failing keeps nothing", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(() => {
      PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW });
    }).not.toThrow();
    expect(valkey.set).not.toHaveBeenCalled();

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    valkey.set.mockRejectedValue(new Error("READONLY"));
    expect(() => {
      PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW });
    }).not.toThrow();
    await Promise.resolve();
  });

  test("every statement TypeORM says failed is handed to it", () => {
    const logger: PostgresQueryLogger = new PostgresQueryLogger({
      slowQueryThresholdMs: 0,
    });

    jest.spyOn(console, "log").mockImplementation(() => {});
    // The error itself, as TypeORM hands it, though its type says a string.
    logger.logQueryError(
      DISK_FULL as unknown as string,
      'INSERT INTO "Incident" ...',
      [],
    );

    expect(valkey.set).toHaveBeenCalledTimes(1);
  });
});

describe("reading it", () => {
  test("none kept, none read", async () => {
    expect(await PostgresDiskFullWrites.read(NOW)).toBeNull();
  });

  test("one older than ten minutes is over", async () => {
    PostgresDiskFullWrites.record({ error: DISK_FULL, nowMs: NOW });

    expect(
      await PostgresDiskFullWrites.read(NOW + DISK_FULL_WRITE_WINDOW_MS + 1),
    ).toBeNull();
  });

  test("Valkey away, or what it holds is not one, reads as none", async () => {
    stored = "not json";
    expect(await PostgresDiskFullWrites.read(NOW)).toBeNull();

    stored = JSON.stringify({ at: "yesterday", error: "x" });
    expect(await PostgresDiskFullWrites.read(NOW)).toBeNull();

    valkey.get.mockRejectedValue(new Error("Connection is closed."));
    expect(await PostgresDiskFullWrites.read(NOW)).toBeNull();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(await PostgresDiskFullWrites.read(NOW)).toBeNull();
  });
});
