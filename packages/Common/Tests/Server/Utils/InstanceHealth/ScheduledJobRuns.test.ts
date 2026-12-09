jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import ScheduledJobRuns, {
  describeRunError,
  toScheduledJobRunRecord,
} from "../../../../Server/Utils/InstanceHealth/ScheduledJobRuns";
import logger from "../../../../Server/Utils/Logger";
import {
  ScheduledJobOutcome,
  ScheduledJobRunRecord,
} from "../../../../Types/InstallationHealth/ScheduledJobsHealth";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * #12929: every run of a scheduled job - and every run skipped because the
 * previous one was still going - leaves a record in Valkey, with or
 * without an OpenTelemetry exporter, so OneUptime Health can say when a
 * job stops running or keeps failing. A record never fails a run.
 */

const STARTED: Date = new Date("2026-12-04T12:00:00.000Z");
const FINISHED: Date = new Date("2026-12-04T12:00:02.500Z");

type Command = [string, ...Array<unknown>];

// A Valkey client that keeps the commands it is sent, and answers `results`.
function fakeClient(results: Array<[Error | null, unknown]> | null = []): {
  client: ClientType;
  commands: Array<Command>;
} {
  const commands: Array<Command> = [];

  const batch: () => Record<string, unknown> = (): Record<string, unknown> => {
    const chain: Record<string, unknown> = {};

    for (const name of ["hset", "hincrby", "expire", "set", "get", "hgetall"]) {
      chain[name] = (...args: Array<unknown>): Record<string, unknown> => {
        commands.push([name, ...args]);
        return chain;
      };
    }

    chain["exec"] = async (): Promise<Array<
      [Error | null, unknown]
    > | null> => {
      return results;
    };

    return chain;
  };

  return {
    client: { multi: batch, pipeline: batch } as unknown as ClientType,
    commands,
  };
}

function connect(client: ClientType | null, isConnected: boolean = true): void {
  jest.spyOn(Redis, "getClient").mockReturnValue(client);
  jest.spyOn(Redis, "isConnected").mockReturnValue(isConnected);
}

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a run's record", () => {
  test("that succeeded says when, how long it took, and clears the failures in a row", async () => {
    const { client, commands } = fakeClient();
    connect(client);

    await ScheduledJobRuns.record({
      jobName: "DataRetention:DeleteOldLogs",
      outcome: ScheduledJobOutcome.Success,
      startedAt: STARTED,
      finishedAt: FINISHED,
    });

    const key: string = "scheduled-job-run:DataRetention:DeleteOldLogs";

    expect(commands).toEqual([
      ["hset", key, { attemptedAt: STARTED.toISOString(), outcome: "success" }],
      [
        "hset",
        key,
        {
          startedAt: STARTED.toISOString(),
          finishedAt: FINISHED.toISOString(),
          durationMs: "2500",
          skipsInARow: "0",
        },
      ],
      [
        "hset",
        key,
        { succeededAt: FINISHED.toISOString(), failuresInARow: "0" },
      ],
      ["expire", key, 35 * 24 * 60 * 60],
      [
        "set",
        "scheduled-job-runs-since",
        FINISHED.toISOString(),
        "EX",
        90 * 24 * 60 * 60,
        "NX",
      ],
      ["expire", "scheduled-job-runs-since", 90 * 24 * 60 * 60],
    ]);
  });

  test("that failed counts one more failure in a row, with the first line of its error", async () => {
    const { client, commands } = fakeClient();
    connect(client);

    await ScheduledJobRuns.record({
      jobName: "Certificates:Renew",
      outcome: ScheduledJobOutcome.Failed,
      startedAt: STARTED,
      finishedAt: FINISHED,
      error: new Error(
        "connect ECONNREFUSED 10.0.0.4:5432\n    at TCP.onconnect",
      ),
    });

    expect(commands).toContainEqual([
      "hincrby",
      "scheduled-job-run:Certificates:Renew",
      "failuresInARow",
      1,
    ]);
    expect(commands).toContainEqual([
      "hset",
      "scheduled-job-run:Certificates:Renew",
      {
        failedAt: FINISHED.toISOString(),
        error: "connect ECONNREFUSED 10.0.0.4:5432",
      },
    ]);
    expect(
      commands.some((command: Command): boolean => {
        return (
          command[0] === "hset" &&
          Object.keys(command[2] as Record<string, unknown>).includes(
            "succeededAt",
          )
        );
      }),
    ).toBe(false);
  });

  test("that was skipped counts one more skip in a row, and keeps the last run's times", async () => {
    const { client, commands } = fakeClient();
    connect(client);

    await ScheduledJobRuns.record({
      jobName: "Telemetry:Compact",
      outcome: ScheduledJobOutcome.Skipped,
      startedAt: STARTED,
      finishedAt: STARTED,
    });

    expect(commands.slice(0, 2)).toEqual([
      [
        "hset",
        "scheduled-job-run:Telemetry:Compact",
        { attemptedAt: STARTED.toISOString(), outcome: "skipped" },
      ],
      ["hincrby", "scheduled-job-run:Telemetry:Compact", "skipsInARow", 1],
    ]);
    expect(
      commands.filter((command: Command): boolean => {
        return command[0] === "hset";
      }),
    ).toHaveLength(1);
  });

  test("never fails the run when Valkey does not take it", async () => {
    connect(fakeClient([[new Error("OOM command not allowed"), null]]).client);

    await expect(
      ScheduledJobRuns.record({
        jobName: "Any",
        outcome: ScheduledJobOutcome.Success,
        startedAt: STARTED,
        finishedAt: FINISHED,
      }),
    ).resolves.toBeUndefined();
    expect(logger.debug).toHaveBeenCalled();
  });

  test("is not written while Valkey is not connected", async () => {
    const { client, commands } = fakeClient();
    connect(client, false);

    await ScheduledJobRuns.record({
      jobName: "Any",
      outcome: ScheduledJobOutcome.Success,
      startedAt: STARTED,
      finishedAt: FINISHED,
    });

    expect(commands).toEqual([]);
  });
});

describe("a run's error", () => {
  test("is its first line, secrets taken out, cut short", () => {
    expect(describeRunError(new Error("\n\n  first line  \nsecond"))).toBe(
      "first line",
    );
    expect(
      describeRunError(
        new Error("could not log in to postgres://oneuptime:hunter2@db:5432/x"),
      ),
    ).not.toContain("hunter2");
    expect(describeRunError(new Error("x".repeat(500)))).toBe(
      `${"x".repeat(300)}...`,
    );
  });

  test("with no message says what kind of error it was, or that it had none", () => {
    const timeout: Error = new Error("");
    timeout.name = "TimeoutException";

    expect(describeRunError(timeout)).toBe("TimeoutException");
    expect(describeRunError(new Error(""))).toBe("An error with no message");
    expect(describeRunError(undefined)).toBe("An error with no message");
    expect(describeRunError("plain words")).toBe("plain words");
    expect(describeRunError({ code: 42 })).toBe('{"code":42}');
  });
});

describe("the records", () => {
  test("are read with since when runs are recorded, a job with no record left out", async () => {
    const { client, commands } = fakeClient([
      [null, null],
      [null, 1],
      [null, "2026-11-01T00:00:00.000Z"],
      [
        null,
        {
          attemptedAt: STARTED.toISOString(),
          outcome: "failed",
          startedAt: STARTED.toISOString(),
          finishedAt: FINISHED.toISOString(),
          durationMs: "2500",
          failedAt: FINISHED.toISOString(),
          error: "boom",
          failuresInARow: "4",
        },
      ],
      [null, {}],
    ]);
    connect(client);

    const reading: Awaited<ReturnType<typeof ScheduledJobRuns.read>> =
      await ScheduledJobRuns.read(["A", "B"], STARTED);

    expect(commands).toEqual([
      [
        "set",
        "scheduled-job-runs-since",
        STARTED.toISOString(),
        "EX",
        90 * 24 * 60 * 60,
        "NX",
      ],
      ["expire", "scheduled-job-runs-since", 90 * 24 * 60 * 60],
      ["get", "scheduled-job-runs-since"],
      ["hgetall", "scheduled-job-run:A"],
      ["hgetall", "scheduled-job-run:B"],
    ]);
    expect(reading?.recordsSince).toBe("2026-11-01T00:00:00.000Z");
    expect([...(reading?.records.keys() || [])]).toEqual(["A"]);
    expect(reading?.records.get("A")).toEqual({
      attemptedAt: STARTED.toISOString(),
      outcome: ScheduledJobOutcome.Failed,
      startedAt: STARTED.toISOString(),
      finishedAt: FINISHED.toISOString(),
      durationMs: 2500,
      succeededAt: null,
      failedAt: FINISHED.toISOString(),
      error: "boom",
      failuresInARow: 4,
      skipsInARow: 0,
    });
  });

  test("cannot be read when Valkey does not answer: null, never all fine", async () => {
    connect(null);
    await expect(ScheduledJobRuns.read(["A"], STARTED)).resolves.toBeNull();

    connect(
      fakeClient([[new Error("LOADING Valkey is loading"), null]]).client,
    );
    await expect(ScheduledJobRuns.read(["A"], STARTED)).resolves.toBeNull();
    expect(logger.warn).toHaveBeenCalled();
  });

  test("hold only what reads as a record", () => {
    expect(toScheduledJobRunRecord(null)).toBeNull();
    expect(toScheduledJobRunRecord({})).toBeNull();

    const odd: ScheduledJobRunRecord | null = toScheduledJobRunRecord({
      attemptedAt: "not a date",
      outcome: "exploded",
      durationMs: "-4",
      failuresInARow: "many",
      skipsInARow: "2",
    });

    expect(odd).toEqual({
      attemptedAt: null,
      outcome: null,
      startedAt: null,
      finishedAt: null,
      durationMs: null,
      succeededAt: null,
      failedAt: null,
      error: null,
      failuresInARow: 0,
      skipsInARow: 2,
    });
  });
});
