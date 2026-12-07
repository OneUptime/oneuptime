import TelemetryInsertRefusals, {
  INSERT_REFUSAL_WINDOW_MS,
  RECORD_INTERVAL_MS,
  TELEMETRY_INSERT_REFUSALS_KEY,
} from "../../../../Server/Utils/Telemetry/TelemetryInsertRefusals";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { ClickHouseError } from "@clickhouse/client";
import type { Mock } from "jest-mock";

/*
 * THE INSERTS CLICKHOUSE REFUSED, FOR ONEUPTIME HEALTH TO SAY (#12765).
 *
 * A writer gives up at once on an insert ClickHouse refuses for a
 * read-only table, a full disk, Keeper or a password - so the backpressure
 * flag, which only retried refusals set, never saw them. It keeps the last
 * one of each table in a Valkey hash, which the doctor reads.
 */

interface FakeValkey {
  hset: Mock<(...args: Array<unknown>) => Promise<number>>;
  pexpire: Mock<(...args: Array<unknown>) => Promise<number>>;
  hdel: Mock<(...args: Array<unknown>) => Promise<number>>;
  hgetall: Mock<(key: string) => Promise<Record<string, string>>>;
}

let valkey: FakeValkey;

const NOW: number = Date.parse("2026-12-04T10:00:00Z");

function refused(code: string): ClickHouseError {
  return new ClickHouseError({
    message: `refused with ${code}`,
    code: code,
    type: "SIMULATED",
  });
}

beforeEach(() => {
  valkey = {
    hset: jest.fn(async (): Promise<number> => {
      return 1;
    }),
    pexpire: jest.fn(async (): Promise<number> => {
      return 1;
    }),
    hdel: jest.fn(async (): Promise<number> => {
      return 1;
    }),
    hgetall: jest.fn(async (): Promise<Record<string, string>> => {
      return {};
    }),
  };
  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(valkey as unknown as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  TelemetryInsertRefusals.reset();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("keeping a refusal", () => {
  test("a read-only table: kept in Valkey, for every pod, with when", () => {
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW,
    });

    expect(valkey.hset).toHaveBeenCalledWith(
      TELEMETRY_INSERT_REFUSALS_KEY,
      "LogItemV3",
      JSON.stringify({ code: "242", at: "2026-12-04T10:00:00.000Z" }),
    );
    expect(valkey.pexpire).toHaveBeenCalledWith(
      TELEMETRY_INSERT_REFUSALS_KEY,
      INSERT_REFUSAL_WINDOW_MS,
    );
    expect(INSERT_REFUSAL_WINDOW_MS).toBe(10 * 60 * 1000);
  });

  test("any other error keeps nothing: overload is the backpressure flag's, a bad row is the row's", () => {
    for (const code of ["252", "202", "27", "60"]) {
      TelemetryInsertRefusals.record({
        tableName: "LogItemV3",
        error: refused(code),
        nowMs: NOW,
      });
    }
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: new Error("socket hang up"),
      nowMs: NOW,
    });

    expect(valkey.hset).not.toHaveBeenCalled();
  });

  test("a table's name that is not one keeps nothing", () => {
    TelemetryInsertRefusals.record({
      tableName: "Log Item\n",
      error: refused("242"),
      nowMs: NOW,
    });

    expect(valkey.hset).not.toHaveBeenCalled();
  });

  test("at most once per ten seconds a table and reason, however many inserts are refused", () => {
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW,
    });
    for (let i: number = 0; i < 50; i++) {
      TelemetryInsertRefusals.record({
        tableName: "LogItemV3",
        error: refused("242"),
        nowMs: NOW + RECORD_INTERVAL_MS - 1,
      });
    }
    expect(valkey.hset).toHaveBeenCalledTimes(1);

    // Another table, or another reason, is its own.
    TelemetryInsertRefusals.record({
      tableName: "SpanItemV3",
      error: refused("242"),
      nowMs: NOW + 1,
    });
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("243"),
      nowMs: NOW + 1,
    });
    expect(valkey.hset).toHaveBeenCalledTimes(3);

    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW + RECORD_INTERVAL_MS,
    });
    expect(valkey.hset).toHaveBeenCalledTimes(4);
  });

  test("a Valkey it cannot reach keeps nothing, and the next refusal tries again", () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW,
    });
    expect(valkey.hset).not.toHaveBeenCalled();

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW + 1,
    });
    expect(valkey.hset).toHaveBeenCalledTimes(1);
  });

  test("a failed write never throws to the insert that kept it", async () => {
    valkey.hset.mockRejectedValue(new Error("OOM command not allowed"));

    expect(() => {
      TelemetryInsertRefusals.record({
        tableName: "LogItemV3",
        error: refused("242"),
        nowMs: NOW,
      });
    }).not.toThrow();

    // The rejection is handled: nothing unhandled reaches the process.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
});

describe("clearing a refusal", () => {
  test("an insert that goes through again clears the table this writer kept, at once", () => {
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW,
    });

    TelemetryInsertRefusals.clear("LogItemV3");
    TelemetryInsertRefusals.clear("LogItemV3");

    expect(valkey.hdel).toHaveBeenCalledTimes(1);
    expect(valkey.hdel).toHaveBeenCalledWith(
      TELEMETRY_INSERT_REFUSALS_KEY,
      "LogItemV3",
    );

    // Refused again, it is kept again at once.
    TelemetryInsertRefusals.record({
      tableName: "LogItemV3",
      error: refused("242"),
      nowMs: NOW + 1,
    });
    expect(valkey.hset).toHaveBeenCalledTimes(2);
  });

  test("an insert into a table this writer did not keep costs nothing", () => {
    TelemetryInsertRefusals.clear("LogItemV3");

    expect(valkey.hdel).not.toHaveBeenCalled();
  });
});

describe("reading the refusals", () => {
  test("those of the last ten minutes, newest first; anything that is not one is left out", async () => {
    valkey.hgetall.mockResolvedValue({
      LogItemV3: JSON.stringify({ code: "242", at: "2026-12-04T09:58:00Z" }),
      SpanItemV3: JSON.stringify({ code: "242", at: "2026-12-04T09:59:30Z" }),
      // Older than the window: a pod that never cleared it.
      MetricItemV3: JSON.stringify({ code: "243", at: "2026-12-04T09:49:59Z" }),
      ExceptionItemV3: "not json",
      MonitorLogV4: JSON.stringify({ code: "60", at: "2026-12-04T09:59:00Z" }),
    });

    expect(await TelemetryInsertRefusals.read(NOW)).toEqual([
      { table: "SpanItemV3", code: "242", at: "2026-12-04T09:59:30.000Z" },
      { table: "LogItemV3", code: "242", at: "2026-12-04T09:58:00.000Z" },
    ]);
    expect(valkey.hgetall).toHaveBeenCalledWith(TELEMETRY_INSERT_REFUSALS_KEY);
  });

  test("none kept, none said", async () => {
    expect(await TelemetryInsertRefusals.read(NOW)).toEqual([]);
  });

  test("a Valkey that cannot be read says nothing either way", async () => {
    valkey.hgetall.mockRejectedValue(new Error("connection lost"));
    expect(await TelemetryInsertRefusals.read(NOW)).toBeNull();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(await TelemetryInsertRefusals.read(NOW)).toBeNull();
  });
});
