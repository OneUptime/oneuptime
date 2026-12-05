import { Command } from "commander";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

const mockExecuteApiRequest: jest.Mock = jest.fn();
const mockGetServerVersion: jest.Mock = jest.fn();

jest.mock("../Core/ApiClient", () => {
  return {
    ...jest.requireActual("../Core/ApiClient"),
    executeApiRequest: (...args: Array<unknown>): unknown => {
      return mockExecuteApiRequest(...args);
    },
    getServerVersion: (...args: Array<unknown>): unknown => {
      return mockGetServerVersion(...args);
    },
  };
});

import { ApiRequestError } from "../Core/ApiClient";
import { buildProgram } from "../Program";
import {
  FOLLOW_MAX_IDLE_INTERVAL_SECONDS,
  FOLLOW_MAX_RETRY_AFTER_SECONDS,
  FOLLOW_OVERLAP_MS,
  nextFollowCursor,
  nextFollowIntervalSeconds,
  parseRetryAfterSeconds,
  parseServerDate,
} from "../Utils/LogFollow";

/*
 * `oneuptime logs --follow` reads no more than the time since its last poll
 * and an overlap, whatever its filter matches, and waits longer between
 * polls that print nothing (#12464).
 */

const CONFIG_FILE: string = path.join(
  os.homedir(),
  ".oneuptime",
  "config.json",
);

interface LogRow {
  time: string;
  timeUnixNano: string;
  severityText: string;
  body: string;
}

function row(time: Date, body: string): LogRow {
  return {
    time: time.toISOString(),
    timeUnixNano: `${time.getTime()}000000`,
    severityText: "Error",
    body,
  };
}

describe("the follow's cursor and wait", () => {
  const answeredAt: Date = new Date("2026-12-03T12:00:00.000Z");

  test("moves the cursor to the server's time of the answer, less the overlap", () => {
    expect(
      nextFollowCursor({
        cursor: new Date("2026-12-03T11:00:00.000Z"),
        answeredAt,
      }),
    ).toEqual(new Date(answeredAt.getTime() - FOLLOW_OVERLAP_MS));
  });

  test("reads the overlap again even past the newest line, for a line that arrives late, and never moves the cursor back", () => {
    const newestLineTime: Date = new Date("2026-12-03T11:59:50.000Z");

    expect(
      nextFollowCursor({
        cursor: new Date("2026-12-03T11:00:00.000Z"),
        newestLineTime,
        answeredAt,
      }),
    ).toEqual(new Date(answeredAt.getTime() - FOLLOW_OVERLAP_MS));
    expect(
      nextFollowCursor({
        cursor: new Date("2026-12-03T13:00:00.000Z"),
        newestLineTime,
        answeredAt,
      }),
    ).toEqual(new Date("2026-12-03T13:00:00.000Z"));
  });

  test("moves the cursor to the newest line printed, as before, when the answer says no time", () => {
    const cursor: Date = new Date("2026-12-03T11:00:00.000Z");
    const newestLineTime: Date = new Date("2026-12-03T11:30:00.000Z");

    expect(nextFollowCursor({ cursor })).toEqual(cursor);
    expect(nextFollowCursor({ cursor, newestLineTime })).toEqual(
      newestLineTime,
    );
    expect(
      nextFollowCursor({
        cursor,
        newestLineTime,
        answeredAt: new Date("not a date"),
      }),
    ).toEqual(newestLineTime);
  });

  test("doubles the wait after a poll that printed nothing, up to the longest idle wait", () => {
    const waits: Array<number> = [];
    let wait: number = 2;

    for (let poll: number = 0; poll < 6; poll++) {
      wait = nextFollowIntervalSeconds({
        lastIntervalSeconds: wait,
        intervalSeconds: 2,
        printedLines: 0,
      });
      waits.push(wait);
    }

    expect(waits).toEqual([4, 8, 16, 30, 30, 30]);
    expect(FOLLOW_MAX_IDLE_INTERVAL_SECONDS).toBe(30);
  });

  test("goes back to --interval after a poll that printed a line, and never waits less than --interval", () => {
    expect(
      nextFollowIntervalSeconds({
        lastIntervalSeconds: 30,
        intervalSeconds: 2,
        printedLines: 1,
      }),
    ).toBe(2);
    expect(
      nextFollowIntervalSeconds({
        lastIntervalSeconds: 60,
        intervalSeconds: 60,
        printedLines: 0,
      }),
    ).toBe(60);
  });

  test("reads a Retry-After in seconds or as a date, at most the longest it waits", () => {
    const now: Date = new Date("2026-12-03T12:00:00.000Z");

    expect(parseRetryAfterSeconds("7", now)).toBe(7);
    expect(parseRetryAfterSeconds("Thu, 03 Dec 2026 12:00:20 GMT", now)).toBe(
      20,
    );
    expect(parseRetryAfterSeconds("86400", now)).toBe(
      FOLLOW_MAX_RETRY_AFTER_SECONDS,
    );
    expect(parseRetryAfterSeconds("Thu, 03 Dec 2026 11:00:00 GMT", now)).toBe(
      0,
    );
    expect(parseRetryAfterSeconds(undefined, now)).toBeUndefined();
    expect(parseRetryAfterSeconds("soon", now)).toBeUndefined();
  });

  test("reads a value that is not a Retry-After as none, so the follow waits its own backoff instead of polling at once", () => {
    const now: Date = new Date("2026-12-03T12:00:00.000Z");

    /*
     * "-5" and "1.5" once read as dates in 2001, so as no wait at all, and a
     * throttled follow polled again at once (#8928).
     */
    for (const value of ["-5", "1.5", "5 seconds", "", "  "]) {
      expect({ value, seconds: parseRetryAfterSeconds(value, now) }).toEqual({
        value,
        seconds: undefined,
      });
    }

    // Whole seconds around the value, as a server writes them.
    expect(parseRetryAfterSeconds(" 12 ", now)).toBe(12);
    expect(parseRetryAfterSeconds("0", now)).toBe(0);
  });

  test("reads the server's time from an answer's Date header", () => {
    expect(parseServerDate("Thu, 03 Dec 2026 12:00:00 GMT")).toEqual(
      new Date("2026-12-03T12:00:00.000Z"),
    );
    expect(parseServerDate("yesterday")).toBeUndefined();
  });
});

describe("oneuptime logs --follow against a quiet filter", () => {
  let consoleLogSpy: jest.SpyInstance;

  function createProgram(): Command {
    const program: Command = buildProgram();
    const silence: (cmd: Command) => void = (cmd: Command): void => {
      cmd.exitOverride();
      cmd.configureOutput({
        writeOut: () => {},
        writeErr: () => {},
      });
      cmd.commands.forEach(silence);
    };
    silence(program);
    return program;
  }

  beforeEach(() => {
    if (fs.existsSync(CONFIG_FILE)) {
      fs.unlinkSync(CONFIG_FILE);
    }
    process.env["ONEUPTIME_API_KEY"] = "sk-test-key-0123456789";
    process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
    process.env["NO_COLOR"] = "1";
    mockExecuteApiRequest.mockReset();
    mockGetServerVersion.mockReset();
    consoleLogSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    jest.spyOn(console, "error").mockImplementation(() => {});
    jest.spyOn(process, "exit").mockImplementation((() => {}) as any);
    jest.useFakeTimers({ now: new Date("2026-12-03T12:00:00.000Z") });
  });

  afterEach(() => {
    jest.useRealTimers();
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
    delete process.env["NO_COLOR"];
    jest.restoreAllMocks();
  });

  /*
   * A fake OneUptime: it holds the project's lines, answers a poll with the
   * newest `limit` of those at or after its cursor, as the API does, says
   * its time in a Date header, and records each poll's cursor and time.
   */
  function fakeOneUptime(lines: Array<LogRow>): Array<{
    at: Date;
    from: Date;
  }> {
    const polls: Array<{ at: Date; from: Date }> = [];

    mockExecuteApiRequest.mockImplementation(
      async (options: {
        query: { time: { value: string } };
        limit: number;
        onAnswerHeaders?: (headers: Record<string, string>) => void;
      }) => {
        const at: Date = new Date();
        const from: Date = new Date(options.query.time.value);
        polls.push({ at, from });

        const visible: Array<LogRow> = lines
          .filter((line: LogRow) => {
            return new Date(line.time) >= from && new Date(line.time) <= at;
          })
          .sort((a: LogRow, b: LogRow) => {
            return b.time.localeCompare(a.time);
          })
          .slice(0, options.limit);

        options.onAnswerHeaders?.({ date: at.toUTCString() });

        return { data: visible };
      },
    );

    return polls;
  }

  function printedBodies(): Array<string> {
    return consoleLogSpy.mock.calls.map((call: Array<unknown>): string => {
      return (JSON.parse(String(call[0])) as { body: string }).body;
    });
  }

  test("reads no more than the wait and the overlap before each poll, and waits up to 30 s between empty polls", async () => {
    const polls: Array<{ at: Date; from: Date }> = fakeOneUptime([]);

    const run: Promise<Command> = createProgram().parseAsync([
      "node",
      "test",
      "logs",
      "--follow",
      "--since",
      "1h",
      "--search",
      "timeout",
      "--json",
    ]);

    await jest.advanceTimersByTimeAsync(5 * 60 * 1000);
    process.emit("SIGINT");
    await jest.advanceTimersByTimeAsync(0);
    await run;

    // The first read is the hour asked for; every one after, a few seconds.
    expect(polls[0]!.at.getTime() - polls[0]!.from.getTime()).toBe(
      60 * 60 * 1000,
    );

    const waits: Array<number> = [];
    for (let index: number = 1; index < polls.length; index++) {
      const poll: { at: Date; from: Date } = polls[index]!;
      const wait: number = poll.at.getTime() - polls[index - 1]!.at.getTime();
      waits.push(wait / 1000);
      expect(poll.at.getTime() - poll.from.getTime()).toBeLessThanOrEqual(
        wait + FOLLOW_OVERLAP_MS,
      );
    }

    expect(waits.slice(0, 7)).toEqual([2, 4, 8, 16, 30, 30, 30]);
    expect(Math.max(...waits)).toBe(FOLLOW_MAX_IDLE_INTERVAL_SECONDS);
  });

  test("prints every line once, in order, across poll boundaries and the overlap", async () => {
    const start: Date = new Date("2026-12-03T12:00:00.000Z");
    const at: (seconds: number) => Date = (seconds: number): Date => {
      return new Date(start.getTime() + seconds * 1000);
    };
    const lines: Array<LogRow> = [
      row(at(-600), "before the follow"),
      // Lines that arrive with the time they were written, at each boundary.
      row(at(1), "a"),
      row(at(2), "b exactly at a poll"),
      row(at(3), "c"),
      row(at(9), "d"),
      row(at(40), "e after the follow went quiet"),
      row(at(41), "f"),
      row(at(130), "g"),
    ];
    fakeOneUptime(lines);

    const run: Promise<Command> = createProgram().parseAsync([
      "node",
      "test",
      "logs",
      "--follow",
      "--since",
      "1h",
      "--json",
    ]);

    await jest.advanceTimersByTimeAsync(4 * 60 * 1000);
    process.emit("SIGINT");
    await jest.advanceTimersByTimeAsync(0);
    await run;

    expect(printedBodies()).toEqual([
      "before the follow",
      "a",
      "b exactly at a poll",
      "c",
      "d",
      "e after the follow went quiet",
      "f",
      "g",
    ]);
  });

  test("prints a line that reaches OneUptime after newer ones, within the overlap", async () => {
    const start: Date = new Date("2026-12-03T12:00:00.000Z");
    const late: LogRow = row(new Date(start.getTime() + 5 * 1000), "late");
    const lines: Array<LogRow> = [
      row(new Date(start.getTime() + 8 * 1000), "newer"),
    ];
    fakeOneUptime(lines);

    const run: Promise<Command> = createProgram().parseAsync([
      "node",
      "test",
      "logs",
      "--follow",
      "--json",
    ]);

    // "newer" is printed by the poll at 10 s; "late" arrives at 20 s.
    await jest.advanceTimersByTimeAsync(15 * 1000);
    lines.push(late);
    await jest.advanceTimersByTimeAsync(60 * 1000);
    process.emit("SIGINT");
    await jest.advanceTimersByTimeAsync(0);
    await run;

    expect(printedBodies()).toEqual(["newer", "late"]);
  });

  test("waits out a 429's Retry-After and polls again, instead of ending the follow", async () => {
    const polls: Array<Date> = [];
    mockExecuteApiRequest.mockImplementation(async () => {
      polls.push(new Date());

      if (polls.length === 2) {
        throw new ApiRequestError({
          statusCode: 429,
          message: "Too many requests",
          retryAfter: "12",
        });
      }

      return { data: [] };
    });

    const run: Promise<Command> = createProgram().parseAsync([
      "node",
      "test",
      "logs",
      "--follow",
      "--json",
    ]);

    await jest.advanceTimersByTimeAsync(20 * 1000);
    process.emit("SIGINT");
    await jest.advanceTimersByTimeAsync(0);
    await run;

    expect(polls.length).toBeGreaterThanOrEqual(3);
    expect((polls[2]!.getTime() - polls[1]!.getTime()) / 1000).toBe(12);
    expect(process.exit).not.toHaveBeenCalled();
  });
});
