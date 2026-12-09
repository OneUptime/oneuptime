import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getQueueFailures } from "../../API/AdminHealthQueueFailures";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import {
  QUEUE_FAILED_JOBS_READ,
  QueueFailuresAnswer,
  UNCHECKED_QUEUE_FAILURES,
} from "Common/Types/InstallationHealth/QueueFailures";
import { SpyInstance } from "jest-mock";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * What the Background Queues page's "Why jobs failed" card reads (#12785):
 * each queue with failed jobs, how many failed and wait, and the reasons
 * its latest failed jobs gave, grouped, with secrets masked. Never a job's
 * data. Valkey here is a stand-in: each queue's counts and failed jobs are
 * the ones given.
 */

type FailedJob = Awaited<
  ReturnType<typeof Queue.getFailedJobsWithDetails>
>[number];

const failedJob: (data: {
  failedReason: string;
  finishedOn: Date | null;
}) => FailedJob = (data: {
  failedReason: string;
  finishedOn: Date | null;
}): FailedJob => {
  return {
    id: "1",
    name: "job",
    data: { customerEmail: "jane@example.com" },
    opts: {},
    returnValue: null,
    progress: null,
    failedReason: data.failedReason,
    stackTrace: ["Error: at worker.js:1"],
    logs: [],
    attemptsMade: 3,
    attemptsStarted: 3,
    stalledCounter: 0,
    priority: null,
    delay: null,
    createdAt: null,
    processedOn: null,
    finishedOn: data.finishedOn,
    queueQualifiedName: null,
    repeatJobKey: null,
    deduplicationId: null,
    processedBy: null,
    parentKey: null,
  };
};

type QueueStats = Awaited<ReturnType<typeof Queue.getQueueStats>>;

const stats: (failed: number, waiting: number) => QueueStats = (
  failed: number,
  waiting: number,
): QueueStats => {
  return {
    waiting,
    active: 0,
    completed: 0,
    failed,
    delayed: 0,
    scheduled: 0,
    repeatable: 0,
    total: failed + waiting,
  };
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("why each queue's jobs failed", () => {
  test("lists the queues with failed jobs, the most failed first, with their reasons grouped and secrets masked", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Queue, "getQueueStats")
      .mockImplementation(async (queueName: QueueName): Promise<QueueStats> => {
        if (queueName === QueueName.Telemetry) {
          return stats(40, 1200);
        }

        if (queueName === QueueName.Worker) {
          return stats(2, 0);
        }

        return stats(0, 0);
      });
    const read: SpyInstance<typeof Queue.getFailedJobsWithDetails> = jest
      .spyOn(Queue, "getFailedJobsWithDetails")
      .mockImplementation(
        async (queueName: QueueName): Promise<Array<FailedJob>> => {
          if (queueName === QueueName.Telemetry) {
            return [
              failedJob({
                failedReason:
                  "connect ECONNREFUSED http://default:hunter2@clickhouse:8123\n    at Socket.connect",
                finishedOn: new Date("2026-12-04T09:00:00.000Z"),
              }),
              failedJob({
                failedReason:
                  "connect ECONNREFUSED http://default:hunter2@clickhouse:8123\n    at other.js:2",
                finishedOn: new Date("2026-12-04T10:00:00.000Z"),
              }),
              failedJob({
                failedReason: "Memory limit (total) exceeded",
                finishedOn: new Date("2026-12-04T08:00:00.000Z"),
              }),
            ];
          }

          return [failedJob({ failedReason: "", finishedOn: null })];
        },
      );

    const answer: QueueFailuresAnswer = await getQueueFailures();

    expect(answer).toEqual({
      checked: true,
      queues: [
        {
          queueName: QueueName.Telemetry,
          failed: 40,
          waiting: 1200,
          reasons: [
            {
              reason:
                "connect ECONNREFUSED http://default:***REDACTED***@clickhouse:8123",
              count: 2,
              lastFailedAt: "2026-12-04T10:00:00.000Z",
            },
            {
              reason: "Memory limit (total) exceeded",
              count: 1,
              lastFailedAt: "2026-12-04T08:00:00.000Z",
            },
          ],
        },
        {
          queueName: QueueName.Worker,
          failed: 2,
          waiting: 0,
          reasons: [{ reason: null, count: 1, lastFailedAt: null }],
        },
      ],
      unreadQueues: [],
    });
    // A queue without a failed job is read no further.
    expect(read).toHaveBeenCalledTimes(2);
    expect(read).toHaveBeenCalledWith(QueueName.Telemetry, {
      start: 0,
      end: QUEUE_FAILED_JOBS_READ - 1,
    });
    // Never a job's data.
    expect(JSON.stringify(answer)).not.toContain("jane@example.com");
    expect(JSON.stringify(answer)).not.toContain("hunter2");
  });

  test("gives each reason in words, the word after a keyword too, with the secret out (#13393)", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Queue, "getQueueStats")
      .mockImplementation(async (queueName: QueueName): Promise<QueueStats> => {
        return queueName === QueueName.Worker ? stats(1, 0) : stats(0, 0);
      });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([
      failedJob({
        failedReason: MESSAGE_WITH_A_SECRET,
        finishedOn: new Date("2026-12-04T09:00:00.000Z"),
      }),
    ]);

    const answer: QueueFailuresAnswer = await getQueueFailures();

    expect(answer.queues[0]?.reasons[0]?.reason).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });

  test("names a queue it could not read, rather than say it has no failed job", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    jest
      .spyOn(Queue, "getQueueStats")
      .mockImplementation(async (queueName: QueueName): Promise<QueueStats> => {
        if (queueName === QueueName.Workflow) {
          throw new Error("Connection is closed.");
        }

        return stats(0, 0);
      });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

    expect(await getQueueFailures()).toEqual({
      checked: true,
      queues: [],
      unreadQueues: [QueueName.Workflow],
    });
    expect(logged).toHaveBeenCalled();
  });

  test("says it could not check while Valkey does not answer, and reads no queue", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    const counted: SpyInstance<typeof Queue.getQueueStats> = jest.spyOn(
      Queue,
      "getQueueStats",
    );

    expect(await getQueueFailures()).toEqual(UNCHECKED_QUEUE_FAILURES);
    expect(counted).not.toHaveBeenCalled();
  });
});
