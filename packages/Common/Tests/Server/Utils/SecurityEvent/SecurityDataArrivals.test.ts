import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import Redis from "../../../../Server/Infrastructure/Redis";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../../Server/Utils/GracefulShutdown";
import logger from "../../../../Server/Utils/Logger";
import SecurityDataArrivals, {
  SECURITY_DATA_ARRIVAL_MARGIN_IN_MS,
  SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE,
  SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
  SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS,
  SecurityDataArrivalsRead,
} from "../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";

jest.mock("../../../../Server/Utils/Logger");

/*
 * WHEN EACH PROJECT'S DATA LAST ARRIVED (#12148), against a recording
 * Valkey: which inserts are stamped, the commands a flush sends, and what a
 * cron reads back. SecurityDataArrivalsValkey.test.ts runs the same on a
 * real Valkey.
 */

type Command = [string, ...Array<unknown>];

interface FakeValkey {
  // Each pipeline's commands, in the order they were sent.
  pipelines: Array<Array<Command>>;
  // What each command answers: a function of the command, or an error.
  answer: (command: Command) => [Error | null, unknown];
  failExec: Error | null;
}

const PROJECT_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const PROJECT_C: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

let fake: FakeValkey;

function fakeClient(): unknown {
  return {
    pipeline: (): unknown => {
      const commands: Array<Command> = [];
      const recorder: Record<string, unknown> = {};

      for (const name of [
        "set",
        "zadd",
        "expire",
        "get",
        "exists",
        "zmscore",
      ]) {
        recorder[name] = (...args: Array<unknown>): unknown => {
          commands.push([name, ...args]);
          return recorder;
        };
      }

      recorder["exec"] = async (): Promise<Array<[Error | null, unknown]>> => {
        fake.pipelines.push(commands);

        if (fake.failExec) {
          throw fake.failExec;
        }

        return commands.map((command: Command): [Error | null, unknown] => {
          return fake.answer(command);
        });
      };

      return recorder;
    },
  };
}

function rowsOf(...projectIds: Array<string | undefined>): Array<JSONObject> {
  return projectIds.map((projectId: string | undefined): JSONObject => {
    return projectId === undefined ? { body: "x" } : { projectId };
  });
}

beforeEach(() => {
  fake = {
    pipelines: [],
    answer: (): [Error | null, unknown] => {
      return [null, "OK"];
    },
    failExec: null,
  };

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Redis, "getClient").mockReturnValue(fakeClient() as never);
  jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation((): void => {
      return undefined;
    });
});

afterEach(async () => {
  // Nothing left for the next test, and no timer left behind.
  fake.answer = (): [Error | null, unknown] => {
    return [null, "OK"];
  };
  fake.failExec = null;
  await SecurityDataArrivals.flush();
  jest.restoreAllMocks();
});

describe("what is stamped", () => {
  test("an insert into a table the pipeline reads stamps each of its projects once, in one round trip, never moving a stamp back", async () => {
    SecurityDataArrivals.recordRows(
      AnalyticsTableName.Log,
      rowsOf(PROJECT_A, PROJECT_A, PROJECT_B, PROJECT_A, undefined),
    );
    SecurityDataArrivals.recordRows(AnalyticsTableName.SecurityEvent, [
      { projectId: PROJECT_C },
    ]);

    await SecurityDataArrivals.flush(1_000_000);

    expect(fake.pipelines).toHaveLength(1);
    expect(fake.pipelines[0]).toEqual([
      [
        "set",
        `security-data-arrivals:${AnalyticsTableName.Log}:since`,
        "1000000",
        "NX",
      ],
      [
        "zadd",
        `security-data-arrivals:${AnalyticsTableName.Log}`,
        "GT",
        "1000000",
        PROJECT_A,
        "1000000",
        PROJECT_B,
      ],
      [
        "expire",
        `security-data-arrivals:${AnalyticsTableName.Log}`,
        SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
      ],
      [
        "expire",
        `security-data-arrivals:${AnalyticsTableName.Log}:since`,
        SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
      ],
      [
        "set",
        `security-data-arrivals:${AnalyticsTableName.SecurityEvent}:since`,
        "1000000",
        "NX",
      ],
      [
        "zadd",
        `security-data-arrivals:${AnalyticsTableName.SecurityEvent}`,
        "GT",
        "1000000",
        PROJECT_C,
      ],
      [
        "expire",
        `security-data-arrivals:${AnalyticsTableName.SecurityEvent}`,
        SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
      ],
      [
        "expire",
        `security-data-arrivals:${AnalyticsTableName.SecurityEvent}:since`,
        SECURITY_DATA_ARRIVALS_TTL_IN_SECONDS,
      ],
    ]);

    // Written once: a second flush has nothing to send.
    await SecurityDataArrivals.flush(2_000_000);
    expect(fake.pipelines).toHaveLength(1);
  });

  test("each table the four pipelines read is stamped, and no other", async () => {
    for (const table of [
      AnalyticsTableName.Log,
      AnalyticsTableName.Span,
      AnalyticsTableName.NetworkFlow,
      AnalyticsTableName.AuditLog,
      AnalyticsTableName.RumSession,
      AnalyticsTableName.SecurityEvent,
    ]) {
      expect(SecurityDataArrivals.isStamped(table)).toBe(true);
    }

    for (const table of [
      AnalyticsTableName.Metric,
      AnalyticsTableName.MonitorLog,
      AnalyticsTableName.ExceptionInstance,
    ]) {
      expect(SecurityDataArrivals.isStamped(table)).toBe(false);
      SecurityDataArrivals.recordRows(table, rowsOf(PROJECT_A));
      SecurityDataArrivals.recordProjects(table, [PROJECT_A]);
    }

    await SecurityDataArrivals.flush();

    expect(fake.pipelines).toEqual([]);
  });

  test("with Valkey down nothing is gathered - the crons then line up every project", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(SecurityDataArrivals.isStamped(AnalyticsTableName.Log)).toBe(false);
    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, rowsOf(PROJECT_A));

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    await SecurityDataArrivals.flush();

    expect(fake.pipelines).toEqual([]);
  });

  test("stamps a create's projects, and skips one with none", async () => {
    SecurityDataArrivals.recordProjects(AnalyticsTableName.AuditLog, [
      PROJECT_B,
      undefined,
      null,
      "",
      PROJECT_B,
    ]);

    await SecurityDataArrivals.flush(5);

    expect(fake.pipelines[0]).toContainEqual([
      "zadd",
      `security-data-arrivals:${AnalyticsTableName.AuditLog}`,
      "GT",
      "5",
      PROJECT_B,
    ]);
  });

  test("a thousand projects to a command, and at most a bounded number held per table", async () => {
    const projectIds: Array<string> = Array.from(
      { length: SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE + 10 },
      (_value: unknown, index: number): string => {
        return `project-${index}`;
      },
    );

    SecurityDataArrivals.recordProjects(AnalyticsTableName.Span, projectIds);
    await SecurityDataArrivals.flush(7);

    const zadds: Array<Command> = fake.pipelines[0]!.filter(
      (command: Command): boolean => {
        return command[0] === "zadd";
      },
    );

    expect(zadds).toHaveLength(
      SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE / 1000,
    );
    expect(
      zadds.reduce((sum: number, command: Command): number => {
        return sum + (command.length - 3) / 2;
      }, 0),
    ).toBe(SECURITY_DATA_ARRIVALS_MAX_PENDING_PER_TABLE);
  });

  test("a flush Valkey refuses is logged, not thrown, and its stamps are not tried again", async () => {
    fake.failExec = new Error(
      "READONLY You can't write against a read only replica.",
    );

    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, rowsOf(PROJECT_A));
    await expect(SecurityDataArrivals.flush()).resolves.toBeUndefined();

    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("READONLY"),
    );

    fake.failExec = null;
    await SecurityDataArrivals.flush();
    expect(fake.pipelines).toHaveLength(1);
  });

  test("a command Valkey answers with an error is logged too", async () => {
    fake.answer = (command: Command): [Error | null, unknown] => {
      return command[0] === "zadd"
        ? [new Error("WRONGTYPE Operation against a key"), null]
        : [null, "OK"];
    };

    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, rowsOf(PROJECT_A));
    await SecurityDataArrivals.flush();

    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("WRONGTYPE"),
    );
  });

  test("a stamp waits at most a second for its flush, gathered with the others of that second", async () => {
    jest.useFakeTimers();

    try {
      SecurityDataArrivals.recordRows(
        AnalyticsTableName.Log,
        rowsOf(PROJECT_A),
      );
      SecurityDataArrivals.recordRows(
        AnalyticsTableName.Log,
        rowsOf(PROJECT_B),
      );
      expect(fake.pipelines).toHaveLength(0);

      jest.advanceTimersByTime(999);
      expect(fake.pipelines).toHaveLength(0);

      jest.advanceTimersByTime(1);
      await Promise.resolve();

      expect(fake.pipelines).toHaveLength(1);
      expect(fake.pipelines[0]![1]).toEqual(
        expect.arrayContaining([PROJECT_A, PROJECT_B]),
      );
    } finally {
      jest.useRealTimers();
    }
  });

  test("the stamps still waiting are written when the process shuts down", async () => {
    SecurityDataArrivals["isShutdownRegistered"] = false;
    const register: SpyInstance<typeof GracefulShutdown.registerHandler> = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation((): void => {
        return undefined;
      });

    SecurityDataArrivals.recordRows(AnalyticsTableName.Log, rowsOf(PROJECT_C));

    expect(register).toHaveBeenCalledTimes(1);
    expect(register.mock.calls[0]![0]).toBe("security-data-arrivals");
    expect(register.mock.calls[0]![1]).toBe(ShutdownPriority.Buffers);

    await register.mock.calls[0]![2]();

    expect(fake.pipelines).toHaveLength(1);
    expect(fake.pipelines[0]![1]).toContain(PROJECT_C);
  });
});

describe("what a cron reads", () => {
  function answerWith(
    since: string | null,
    scores: Record<string, string | null>,
    stampsExist: boolean = true,
  ): void {
    fake.answer = (command: Command): [Error | null, unknown] => {
      if (command[0] === "get") {
        return [null, since];
      }

      if (command[0] === "exists") {
        return [null, stampsExist ? 1 : 0];
      }

      if (command[0] === "zmscore") {
        return [
          null,
          (command.slice(2) as Array<string>).map(
            (projectId: string): string | null => {
              return scores[projectId] ?? null;
            },
          ),
        ];
      }

      return [null, "OK"];
    };
  }

  test("each project's latest insert, and the stamps' start for one with none, in one round trip", async () => {
    answerWith("1000", { [PROJECT_A]: "5000", [PROJECT_B]: null });

    const read: SecurityDataArrivalsRead | null =
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [
        PROJECT_A,
        PROJECT_B,
      ]);

    expect(fake.pipelines).toEqual([
      [
        ["get", `security-data-arrivals:${AnalyticsTableName.Log}:since`],
        ["exists", `security-data-arrivals:${AnalyticsTableName.Log}`],
        [
          "zmscore",
          `security-data-arrivals:${AnalyticsTableName.Log}`,
          PROJECT_A,
          PROJECT_B,
        ],
      ],
    ]);
    expect(read!.since).toBe(1000);
    expect(read!.arrivedAt(PROJECT_A)).toBe(5000);
    expect(read!.arrivedAt(PROJECT_B)).toBe(1000);
    expect(read!.arrivedAt(PROJECT_C)).toBe(1000);
  });

  test("a thousand projects to a command", async () => {
    answerWith("1", {});

    await SecurityDataArrivals.read(
      AnalyticsTableName.Span,
      Array.from({ length: 2500 }, (_value: unknown, index: number): string => {
        return `project-${index}`;
      }),
    );

    expect(
      fake.pipelines[0]!.map((command: Command): number => {
        return command.length;
      }),
    ).toEqual([2, 2, 1002, 1002, 502]);
  });

  test("nothing - so every project is due - before the stamps began, after they were lost, with Valkey down, when it fails, and for a table not stamped", async () => {
    answerWith(null, { [PROJECT_A]: "5000" });
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();

    // The start kept, the stamps evicted: what they said is not known.
    answerWith("1000", {}, false);
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();

    answerWith("garbage", {});
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();

    answerWith("1000", {});
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Metric, [PROJECT_A]),
    ).toBeNull();

    fake.failExec = new Error("connection lost");
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();
    fake.failExec = null;

    fake.answer = (): [Error | null, unknown] => {
      return [new Error("NOPERM"), null];
    };
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(
      await SecurityDataArrivals.read(AnalyticsTableName.Log, [PROJECT_A]),
    ).toBeNull();
  });
});

describe("whether a project's turn is due", () => {
  const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
  const READ_THROUGH: Date = new Date("2026-12-03T09:59:00.000Z");

  function arrivals(arrivedAt: number): SecurityDataArrivalsRead {
    return {
      since: 0,
      arrivedAt: (): number => {
        return arrivedAt;
      },
    };
  }

  function isDue(data: {
    arrivals?: SecurityDataArrivalsRead | null;
    readThrough?: Date | null;
    lastTurnAt?: Date | null;
  }): boolean {
    return SecurityDataArrivals.isTurnDue({
      arrivals:
        data.arrivals === undefined
          ? arrivals(READ_THROUGH.getTime() - 10 * 60 * 1000)
          : data.arrivals,
      projectId: PROJECT_A,
      readThrough:
        data.readThrough === undefined ? READ_THROUGH : data.readThrough,
      lastTurnAt:
        data.lastTurnAt === undefined
          ? new Date(NOW.getTime() - 60 * 1000)
          : data.lastTurnAt,
      now: NOW,
    });
  }

  test("not due when nothing arrived since what its turns read, less the margin", () => {
    expect(isDue({})).toBe(false);
    expect(
      isDue({
        arrivals: arrivals(
          READ_THROUGH.getTime() - SECURITY_DATA_ARRIVAL_MARGIN_IN_MS,
        ),
      }),
    ).toBe(false);
  });

  test("due when something arrived after it, or within the margin before it", () => {
    expect(
      isDue({
        arrivals: arrivals(
          READ_THROUGH.getTime() - SECURITY_DATA_ARRIVAL_MARGIN_IN_MS + 1,
        ),
      }),
    ).toBe(true);
    expect(isDue({ arrivals: arrivals(READ_THROUGH.getTime() + 1) })).toBe(
      true,
    );
  });

  test("due when it cannot be told: the arrivals unknown, a source never read, a turn never run", () => {
    expect(isDue({ arrivals: null })).toBe(true);
    expect(isDue({ readThrough: null })).toBe(true);
    expect(isDue({ lastTurnAt: null })).toBe(true);
  });

  test("due with nothing new once its last turn is the idle interval old", () => {
    expect(
      isDue({
        lastTurnAt: new Date(
          NOW.getTime() - SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS + 1,
        ),
      }),
    ).toBe(false);
    expect(
      isDue({
        lastTurnAt: new Date(
          NOW.getTime() - SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS,
        ),
      }),
    ).toBe(true);
  });
});
