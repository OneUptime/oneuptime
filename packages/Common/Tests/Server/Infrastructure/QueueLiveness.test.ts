jest.mock("../../../Server/Utils/Logger", () => {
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

import QueueLiveness, {
  getOverdueScoreRange,
  getQueueWorkerName,
  OVERDUE_SCHEDULED_JOB_AFTER_MS,
  QueueLivenessAnswer,
  QueueLivenessClient,
  readWorkersFromClientList,
} from "../../../Server/Infrastructure/QueueLiveness";
import { QueueName } from "../../../Server/Infrastructure/Queue";
import Redis from "../../../Server/Infrastructure/Redis";
import logger from "../../../Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * #12927: whether anything works each queue, read from Valkey - the
 * workers BullMQ names after a queue in CLIENT LIST, and the scheduled jobs
 * of its delayed set more than five minutes past their time - against a
 * stand-in for the queues' Valkey connection.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const DELAYED_SCORE_MULTIPLIER: number = 0x1000;

// The connection name BullMQ gives a queue's workers.
const connectionOf: (queueName: string) => string = (
  queueName: string,
): string => {
  return `bull:${Buffer.from(queueName).toString("base64")}`;
};

// One CLIENT LIST line, as Valkey writes it.
const client: (data: {
  id: number;
  name: string;
  db?: number;
}) => string = (data: { id: number; name: string; db?: number }): string => {
  return `id=${data.id} addr=10.0.0.${data.id}:6379 laddr=10.0.0.1:6379 fd=8 name=${data.name} age=12 idle=0 flags=b db=${data.db ?? 0} sub=0 psub=0 cmd=bzpopmin user=default`;
};

interface DelayedJob {
  queueName: QueueName;
  dueAt: Date;
}

// The queues' Valkey: CLIENT LIST's answer, and ZCOUNT over the delayed jobs given.
const valkey: (data: {
  clients?: Array<string>;
  clientListError?: Error;
  delayed?: Array<DelayedJob>;
}) => QueueLivenessClient & {
  zcountCalls: Array<[string, string | number, string | number]>;
} = (data: {
  clients?: Array<string>;
  clientListError?: Error;
  delayed?: Array<DelayedJob>;
}): QueueLivenessClient & {
  zcountCalls: Array<[string, string | number, string | number]>;
} => {
  const zcountCalls: Array<[string, string | number, string | number]> = [];

  return {
    zcountCalls,
    client: async (): Promise<unknown> => {
      if (data.clientListError) {
        throw data.clientListError;
      }

      // Our own connection, unnamed, is always listed.
      return [client({ id: 1, name: "" }), ...(data.clients || [])].join("\n");
    },
    zcount: async (
      key: string,
      min: string | number,
      max: string | number,
    ): Promise<number> => {
      zcountCalls.push([key, min, max]);

      const bound: string = String(max);
      const isExclusive: boolean = bound.startsWith("(");
      const limit: number = Number(isExclusive ? bound.slice(1) : bound);

      return (data.delayed || []).filter((job: DelayedJob): boolean => {
        if (`bull:${job.queueName}:delayed` !== key) {
          return false;
        }

        // BullMQ's score: the time the job is due, times 0x1000, plus a counter.
        const score: number =
          job.dueAt.getTime() * DELAYED_SCORE_MULTIPLIER + 7;

        return isExclusive ? score < limit : score <= limit;
      }).length;
    },
  };
};

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a worker's name", () => {
  test("is its release, with nothing CLIENT SETNAME refuses", () => {
    expect(getQueueWorkerName("14.0.108")).toBe("14.0.108");
    expect(getQueueWorkerName("enterprise release 1")).toBe(
      "enterprise-release-1",
    );
    expect(getQueueWorkerName("a\nb")).toBe("a-b");
    expect(getQueueWorkerName("x".repeat(100))).toHaveLength(64);
  });

  test("is left out for an empty or unknown release, so the worker is still counted", () => {
    expect(getQueueWorkerName("")).toBeUndefined();
    expect(getQueueWorkerName("   ")).toBeUndefined();
    // What a server without APP_VERSION reports.
    expect(getQueueWorkerName("unknown")).toBeUndefined();
  });
});

describe("the workers in CLIENT LIST", () => {
  test("counts a queue's named and unnamed workers, by release", () => {
    const workers: ReturnType<typeof readWorkersFromClientList> =
      readWorkersFromClientList({
        clientList: [
          client({ id: 2, name: `${connectionOf("Worker")}:w:14.0.108` }),
          client({ id: 3, name: `${connectionOf("Worker")}:w:14.0.108` }),
          client({ id: 4, name: `${connectionOf("Worker")}:w:14.0.107` }),
          client({ id: 5, name: connectionOf("Worker") }),
          client({
            id: 6,
            name: `${connectionOf("WorkerCritical")}:w:14.0.108`,
          }),
        ].join("\r\n"),
        queueNames: [
          QueueName.Worker,
          QueueName.WorkerCritical,
          QueueName.Workflow,
        ],
        db: 0,
      });

    expect(workers.get(QueueName.Worker)).toEqual({
      workers: 4,
      releases: [
        { release: "14.0.108", workers: 2 },
        { release: "14.0.107", workers: 1 },
        { release: null, workers: 1 },
      ],
    });
    expect(workers.get(QueueName.WorkerCritical)).toEqual({
      workers: 1,
      releases: [{ release: "14.0.108", workers: 1 }],
    });
    expect(workers.get(QueueName.Workflow)).toEqual({
      workers: 0,
      releases: [],
    });
  });

  test("leaves out what is not a worker: queue events, other queues, other databases", () => {
    const workers: ReturnType<typeof readWorkersFromClientList> =
      readWorkersFromClientList({
        clientList: [
          // BullMQ's QueueEvents connection.
          client({ id: 2, name: `${connectionOf("Worker")}:qe` }),
          // A queue with a name that starts the same.
          client({ id: 3, name: `${connectionOf("WorkerCritical")}` }),
          // Another install's queues, on another database of the same Valkey.
          client({ id: 4, name: `${connectionOf("Worker")}:w:13.0.1`, db: 3 }),
          client({ id: 5, name: "oneuptime-cache" }),
        ].join("\n"),
        queueNames: [QueueName.Worker],
        db: 0,
      });

    expect(workers.get(QueueName.Worker)).toEqual({
      workers: 0,
      releases: [],
    });
  });
});

describe("overdue scheduled jobs", () => {
  test("are counted by BullMQ's score, due more than five minutes ago", () => {
    const dueBefore: number = NOW.getTime() - OVERDUE_SCHEDULED_JOB_AFTER_MS;

    expect(getOverdueScoreRange(dueBefore)).toEqual({
      min: "-inf",
      max: `(${dueBefore * DELAYED_SCORE_MULTIPLIER}`,
    });
  });
});

describe("reading the queues", () => {
  test("a cron queue no server works: nothing waits, its scheduled jobs are overdue, and it has no worker", async () => {
    const queues: ReturnType<typeof valkey> = valkey({
      clients: [
        client({ id: 2, name: `${connectionOf("Telemetry")}:w:14.0.108` }),
      ],
      delayed: [
        // Three of WorkerCritical's crons, due 6, 9 and 20 minutes ago.
        { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(6) },
        { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(9) },
        { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(20) },
        // Due a minute ago, and in a minute: not overdue.
        { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(1) },
        { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(-1) },
      ],
    });

    const answers: Array<QueueLivenessAnswer> = await QueueLiveness.read({
      queueNames: [QueueName.WorkerCritical, QueueName.Telemetry],
      now: NOW,
      client: queues,
      db: 0,
    });

    expect(answers).toEqual([
      {
        queueName: QueueName.WorkerCritical,
        workers: 0,
        releases: [],
        overdue: 3,
      },
      {
        queueName: QueueName.Telemetry,
        workers: 1,
        releases: [{ release: "14.0.108", workers: 1 }],
        overdue: 0,
      },
    ]);
    expect(queues.zcountCalls[0]).toEqual([
      "bull:WorkerCritical:delayed",
      "-inf",
      `(${(NOW.getTime() - OVERDUE_SCHEDULED_JOB_AFTER_MS) * DELAYED_SCORE_MULTIPLIER}`,
    ]);

    // OneUptime Health: something to fix, naming the queue, though nothing waits.
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate({
        isPostgresConnected: true,
        isClickhouseConnected: true,
        isValkeyConnected: true,
        migrations: { pending: 0, failure: null },
        clickhouseDisks: [],
        queues: answers.map((answer: QueueLivenessAnswer) => {
          return {
            name: answer.queueName,
            waiting: 0,
            workers: answer.workers,
            overdue: answer.overdue,
          };
        }),
        version: {
          current: "14.0.108",
          latest: "14.0.108",
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: null,
      });

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      [InstallationHealthFindingId.NoQueueWorkers, InstallationHealthLevel.Fix],
    ]);
    expect(findings[0]!.sentence).toBe(
      "No server takes jobs from these queues: WorkerCritical. On-call paging, escalations and heartbeat checks are not running.",
    );
  });

  test("where Valkey refuses CLIENT LIST, the workers are unknown, never none", async () => {
    const answers: Array<QueueLivenessAnswer> = await QueueLiveness.read({
      queueNames: [QueueName.WorkerCritical],
      now: NOW,
      client: valkey({
        clientListError: new Error("ERR unknown command 'client'"),
        delayed: [
          { queueName: QueueName.WorkerCritical, dueAt: minutesAgo(30) },
        ],
      }),
      db: 0,
    });

    expect(answers).toEqual([
      {
        queueName: QueueName.WorkerCritical,
        workers: null,
        releases: [],
        overdue: 1,
      },
    ]);
    expect(logger.warn).not.toHaveBeenCalled();

    const answer: ReturnType<typeof InstallationHealthUtil.getAnswer> =
      InstallationHealthUtil.getAnswer({
        facts: {
          isPostgresConnected: true,
          isClickhouseConnected: true,
          isValkeyConnected: true,
          migrations: { pending: 0, failure: null },
          clickhouseDisks: [],
          queues: [
            {
              name: QueueName.WorkerCritical,
              waiting: 0,
              workers: answers[0]!.workers,
              overdue: answers[0]!.overdue,
            },
          ],
          version: {
            current: "14.0.108",
            latest: null,
            isUpdateAvailable: false,
            isUpdateCheckDisabled: true,
          },
          serverSetup: null,
        },
        addressProof: null,
        checkedAt: NOW.toISOString(),
      });

    // No finding says the queue has no worker; its late jobs are still named.
    expect(
      answer.findings.map((finding: InstallationHealthFinding) => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.ScheduledJobsOverdue]);
    expect(answer.checked).not.toContain(InstallationHealthCheck.QueueWorkers);
  });

  test("an ACL that refuses CLIENT, or a Valkey that does not answer in time, leaves the workers unknown", async () => {
    const refused: Array<QueueLivenessAnswer> = await QueueLiveness.read({
      queueNames: [QueueName.Worker],
      now: NOW,
      client: valkey({
        clientListError: new Error(
          "NOPERM this user has no permissions to run the 'client|list' command",
        ),
      }),
      db: 0,
    });

    expect(refused[0]!.workers).toBeNull();
    expect(refused[0]!.overdue).toBe(0);

    const slow: Array<QueueLivenessAnswer> = await QueueLiveness.read({
      queueNames: [QueueName.Worker],
      now: NOW,
      client: {
        client: (): Promise<unknown> => {
          return new Promise<unknown>(() => {
            // Never answers.
          });
        },
        zcount: (): Promise<number> => {
          return new Promise<number>(() => {
            // Never answers.
          });
        },
      },
      db: 0,
      timeoutInMs: 20,
    });

    expect(slow).toEqual([
      {
        queueName: QueueName.Worker,
        workers: null,
        releases: [],
        overdue: null,
      },
    ]);
  });

  test("with Valkey not connected, nothing is asked and nothing is known", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(
      QueueLiveness.read({ queueNames: [QueueName.Worker], now: NOW }),
    ).resolves.toEqual([
      {
        queueName: QueueName.Worker,
        workers: null,
        releases: [],
        overdue: null,
      },
    ]);
  });
});
