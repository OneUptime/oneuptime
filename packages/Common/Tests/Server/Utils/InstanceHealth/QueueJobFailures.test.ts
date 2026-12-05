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
import QueueJobFailures from "../../../../Server/Utils/InstanceHealth/QueueJobFailures";
import logger from "../../../../Server/Utils/Logger";
import {
  InstallationHealthQueueFailures,
  QueueJobFailureGroup,
} from "../../../../Types/InstallationHealth/QueueJobFailuresHealth";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * #12932: each background job that fails for good is counted in Valkey by
 * its queue and name - a job that removes itself when done too, which
 * leaves no failed job - with its latest reason, so OneUptime Health can
 * say which jobs keep failing on every edition. A count never fails a job,
 * and never holds a job's data.
 */

const NOW: Date = new Date("2026-12-04T12:40:30.000Z");
const HOUR_START: number = Date.parse("2026-12-04T12:00:00.000Z");
const PREVIOUS_HOUR_START: number = Date.parse("2026-12-04T11:00:00.000Z");

const minute: (iso: string) => number = (iso: string): number => {
  return Date.parse(iso);
};

type Command = [string, ...Array<unknown>];

// A Valkey client that keeps the commands it is sent, and answers `results`.
function fakeClient(results: Array<[Error | null, unknown]> | null = []): {
  client: ClientType;
  commands: Array<Command>;
} {
  const commands: Array<Command> = [];

  const batch: () => Record<string, unknown> = (): Record<string, unknown> => {
    const chain: Record<string, unknown> = {};

    for (const name of ["hset", "hincrby", "expire", "hgetall"]) {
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

describe("whether a job failed for good", () => {
  test("a job BullMQ finished is a failure; one it tries again is not yet", () => {
    expect(
      QueueJobFailures.isFinalFailure({
        name: "Monitor:StatusFollowUp",
        finishedOn: NOW.getTime(),
        attemptsMade: 1,
        opts: { attempts: 1 },
      }),
    ).toBe(true);
    expect(
      QueueJobFailures.isFinalFailure({
        name: "ProcessTelemetry",
        attemptsMade: 1,
        opts: { attempts: 3 },
      }),
    ).toBe(false);
    expect(
      QueueJobFailures.isFinalFailure({
        name: "ProcessTelemetry",
        attemptsMade: 3,
        opts: { attempts: 3 },
      }),
    ).toBe(true);
    // A job with one try: its first failure is its last.
    expect(
      QueueJobFailures.isFinalFailure({ name: "Workflow", attemptsMade: 1 }),
    ).toBe(true);
    expect(QueueJobFailures.isFinalFailure(undefined)).toBe(false);
  });
});

describe("a failure's count", () => {
  test("adds one to its queue's hour, at its minute and name, and keeps its latest reason, secrets out, for two days", async () => {
    const { client, commands } = fakeClient();
    connect(client);

    await QueueJobFailures.record({
      queueName: "WorkerNotifications",
      jobName: "Incident:SendNotificationToSubscribers",
      error: new Error(
        "SMTP connection refused: password=hunter2\n    at Socket.connect (net.js:1:1)",
      ),
      at: NOW,
    });

    const countsKey: string = `queue-job-failures:WorkerNotifications:${HOUR_START}`;
    const latestKey: string = "queue-job-failures-latest:WorkerNotifications";

    expect(commands).toEqual([
      [
        "hincrby",
        countsKey,
        `${minute("2026-12-04T12:40:00.000Z")}|Incident:SendNotificationToSubscribers`,
        1,
      ],
      ["expire", countsKey, 172800],
      [
        "hset",
        latestKey,
        "Incident:SendNotificationToSubscribers",
        expect.any(String),
      ],
      ["expire", latestKey, 172800],
    ]);

    const latest: { at: string; reason: string } = JSON.parse(
      commands[2]?.[3] as string,
    );

    expect(latest.at).toBe(NOW.toISOString());
    // Its first line only, the password masked: never the stack, never the job's data.
    expect(latest.reason).toContain("SMTP connection refused");
    expect(latest.reason).not.toContain("hunter2");
    expect(latest.reason).not.toContain("Socket.connect");
  });

  test("of a job named after what it works on is counted under one name", async () => {
    const { client, commands } = fakeClient();
    connect(client);

    await QueueJobFailures.record({
      queueName: "Workflow",
      jobName: "workflow-5f2b8c1e-9a4d-4e2b-8c3f-1a2b3c4d5e6f",
      error: new Error("Component failed"),
      at: NOW,
    });

    expect(commands[0]?.[2]).toBe(
      `${minute("2026-12-04T12:40:00.000Z")}|workflow-<id>`,
    );
    expect(commands[2]?.[2]).toBe("workflow-<id>");
  });

  test("is dropped, never thrown, when Valkey refuses it or is away", async () => {
    const { client } = fakeClient([
      [new Error("OOM command not allowed"), null],
    ]);
    connect(client);

    await expect(
      QueueJobFailures.record({
        queueName: "Worker",
        jobName: "Billing:Report",
        error: new Error("boom"),
        at: NOW,
      }),
    ).resolves.toBeUndefined();
    expect(logger.debug).toHaveBeenCalledTimes(1);

    const away: { client: ClientType; commands: Array<Command> } = fakeClient();
    connect(away.client, false);

    await QueueJobFailures.record({
      queueName: "Worker",
      jobName: "Billing:Report",
      error: new Error("boom"),
      at: NOW,
    });

    expect(away.commands).toEqual([]);
  });
});

describe("the jobs that failed in the last hour", () => {
  // Two queues: three hashes each - this hour's counts, the last hour's, the latest failures.
  const answers: () => Array<[Error | null, unknown]> = (): Array<
    [Error | null, unknown]
  > => {
    return [
      [
        null,
        {
          [`${minute("2026-12-04T12:39:00.000Z")}|Incident:SendNotificationToSubscribers`]:
            "7",
          [`${minute("2026-12-04T12:31:00.000Z")}|Incident:SendNotificationToSubscribers`]:
            "4",
          [`${minute("2026-12-04T12:10:00.000Z")}|Incident:SendNotificationToSubscribers`]:
            "2",
          [`${minute("2026-12-04T12:05:00.000Z")}|Monitor:StatusFollowUp`]: "1",
        },
      ],
      [
        null,
        {
          // In the hour: from 11:40.
          [`${minute("2026-12-04T11:50:00.000Z")}|Monitor:StatusFollowUp`]: "2",
          // Older than the hour: not listed.
          [`${minute("2026-12-04T11:20:00.000Z")}|Monitor:StatusFollowUp`]:
            "30",
        },
      ],
      [
        null,
        {
          "Incident:SendNotificationToSubscribers": JSON.stringify({
            at: "2026-12-04T12:39:41.000Z",
            reason: "SMTP connection refused",
          }),
          "Monitor:StatusFollowUp": JSON.stringify({
            at: "2026-12-04T12:05:12.000Z",
            reason: "Monitor not found",
          }),
        },
      ],
      [null, {}],
      [null, {}],
      [null, {}],
    ];
  };

  test("are read in one round trip, counted in the hour and its last 15 minutes, the most failing now first", async () => {
    const { client, commands } = fakeClient(answers());
    connect(client);

    const jobs: Array<QueueJobFailureGroup> | null =
      await QueueJobFailures.read(["WorkerNotifications", "Worker"], NOW);

    expect(commands).toEqual([
      ["hgetall", `queue-job-failures:WorkerNotifications:${HOUR_START}`],
      [
        "hgetall",
        `queue-job-failures:WorkerNotifications:${PREVIOUS_HOUR_START}`,
      ],
      ["hgetall", "queue-job-failures-latest:WorkerNotifications"],
      ["hgetall", `queue-job-failures:Worker:${HOUR_START}`],
      ["hgetall", `queue-job-failures:Worker:${PREVIOUS_HOUR_START}`],
      ["hgetall", "queue-job-failures-latest:Worker"],
    ]);

    expect(jobs).toEqual([
      {
        queue: "WorkerNotifications",
        job: "Incident:SendNotificationToSubscribers",
        lastHour: 13,
        // From 12:25, the minute the window starts in.
        lastFifteenMinutes: 11,
        firstAt: "2026-12-04T12:10:00.000Z",
        lastAt: "2026-12-04T12:39:41.000Z",
        reason: "SMTP connection refused",
      },
      {
        queue: "WorkerNotifications",
        job: "Monitor:StatusFollowUp",
        lastHour: 3,
        lastFifteenMinutes: 0,
        firstAt: "2026-12-04T11:50:00.000Z",
        lastAt: "2026-12-04T12:05:12.000Z",
        reason: "Monitor not found",
      },
    ]);
  });

  test("give each queue its failures, the latest's job and reason, and zero for a quiet one", async () => {
    const { client } = fakeClient(answers());
    connect(client);

    const queues: Map<string, InstallationHealthQueueFailures> | null =
      await QueueJobFailures.readQueues(["WorkerNotifications", "Worker"], NOW);

    expect(queues?.get("WorkerNotifications")).toEqual({
      lastFifteenMinutes: 11,
      lastHour: 16,
      lastAt: "2026-12-04T12:39:41.000Z",
      job: "Incident:SendNotificationToSubscribers",
      reason: "SMTP connection refused",
    });
    expect(queues?.get("Worker")).toEqual({
      lastFifteenMinutes: 0,
      lastHour: 0,
      lastAt: null,
      job: null,
      reason: null,
    });
  });

  test("that could not be read are null, never none", async () => {
    const { client } = fakeClient([[new Error("LOADING"), null]]);
    connect(client);

    await expect(QueueJobFailures.read(["Worker"], NOW)).resolves.toBeNull();
    await expect(
      QueueJobFailures.readQueues(["Worker"], NOW),
    ).resolves.toBeNull();
    expect(logger.warn).toHaveBeenCalled();

    connect(null, false);

    await expect(QueueJobFailures.read(["Worker"], NOW)).resolves.toBeNull();
  });
});
