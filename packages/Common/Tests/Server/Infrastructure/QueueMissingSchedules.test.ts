import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import logger from "../../../Server/Utils/Logger";
import { RepeatableJob } from "bullmq";

/*
 * A SCHEDULE VALKEY LOSES WHILE THE PROCESS RUNS IS PUT BACK (#12935).
 *
 * Each process put its schedules back only when its connection to Valkey
 * became ready again. A schedule lost while the connection stayed up - a
 * FLUSHALL or FLUSHDB, a key evicted by a Valkey whose maxmemory-policy is
 * not noeviction, a repeatable removed in the queue dashboard, or a put-back
 * that failed - stayed gone until the process restarted, and its job never
 * ran again, silently. Now the schedule-claim refresh, every minute, looks
 * for each schedule the process held at its last refresh and adds back any
 * that Valkey no longer has: not one retired on purpose, nor one another
 * release claims.
 *
 * The Valkey here keeps strings with a lapse on a clock of the test's own,
 * and each queue's schedules as BullMQ's repeat set does: a schedule added
 * is listed until it is removed. It logs every write and every schedule
 * BullMQ is handed, in order.
 */

jest.mock("../../../Server/Utils/Logger");

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...jest.requireActual("../../../Server/EnvironmentConfig"),
    AppVersion: "14.0.103",
  };
});

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: { getRedisOptions: jest.fn().mockReturnValue({}) },
  };
});

type MockStoredValue = { value: string; expiresAt: number };

const mockValues: Map<string, MockStoredValue> = new Map<
  string,
  MockStoredValue
>();
const mockLog: Array<string> = [];
const mockReadyHandlers: Map<string, () => Promise<void>> = new Map<
  string,
  () => Promise<void>
>();
const mockState: {
  now: number;
  failedAddsToCome: number;
  failListing: boolean;
} = {
  now: Date.UTC(2026, 11, 4, 9, 0, 0),
  failedAddsToCome: 0,
  failListing: false,
};

// Each queue's repeat set: its schedules by key.
const mockSchedules: Map<string, Map<string, RepeatableJob>> = new Map<
  string,
  Map<string, RepeatableJob>
>();

function mockSchedulesOf(queueName: string): Map<string, RepeatableJob> {
  let schedules: Map<string, RepeatableJob> | undefined =
    mockSchedules.get(queueName);

  if (!schedules) {
    schedules = new Map<string, RepeatableJob>();
    mockSchedules.set(queueName, schedules);
  }

  return schedules;
}

function mockRead(key: string): string | null {
  const stored: MockStoredValue | undefined = mockValues.get(key);

  if (!stored || stored.expiresAt <= mockState.now) {
    return null;
  }

  return stored.value;
}

type MockClient = {
  on: jest.Mock;
  get: jest.Mock;
  mget: jest.Mock;
  set: jest.Mock;
  del: jest.Mock;
  pipeline: jest.Mock;
};

function mockClientFor(queueName: string): MockClient {
  const client: MockClient = {
    on: jest.fn((event: string, handler: () => Promise<void>) => {
      if (event === "ready") {
        mockReadyHandlers.set(queueName, handler);
      }
    }),
    get: jest.fn(async (key: string) => {
      return mockRead(key);
    }),
    mget: jest.fn(async (keys: Array<string>) => {
      return keys.map(mockRead);
    }),
    set: jest.fn(
      async (key: string, value: string, _unit: string, ttl: number) => {
        mockLog.push(`set ${key}`);
        mockValues.set(key, { value, expiresAt: mockState.now + ttl });
        return "OK";
      },
    ),
    del: jest.fn(async (key: string) => {
      mockLog.push(`del ${key}`);
      return mockValues.delete(key) ? 1 : 0;
    }),
    pipeline: jest.fn(() => {
      const commands: Array<() => Promise<unknown>> = [];

      const pipeline: {
        set: (...args: Array<unknown>) => unknown;
        exec: () => Promise<Array<[Error | null, unknown]>>;
      } = {
        set: (key: unknown, value: unknown, unit: unknown, ttl: unknown) => {
          commands.push(() => {
            return client.set(key, value, unit, ttl);
          });
          return pipeline;
        },
        exec: async () => {
          const results: Array<[Error | null, unknown]> = [];

          for (const command of commands) {
            results.push([null, await command()]);
          }

          return results;
        },
      };

      return pipeline;
    }),
  };

  return client;
}

type MockBullQueue = {
  name: string;
  getRepeatableJobs: jest.Mock;
  removeRepeatableByKey: jest.Mock;
  getJob: jest.Mock;
  clean: jest.Mock;
  add: jest.Mock;
  client: Promise<MockClient>;
  redis: MockClient;
};

const mockBullQueues: Map<string, MockBullQueue> = new Map<
  string,
  MockBullQueue
>();

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: jest.fn().mockImplementation((name: string) => {
      const redis: MockClient = mockClientFor(name);

      const instance: MockBullQueue = {
        name,
        getRepeatableJobs: jest.fn(async () => {
          if (mockState.failListing) {
            throw new Error("Connection is closed.");
          }

          return Array.from(mockSchedulesOf(name).values());
        }),
        removeRepeatableByKey: jest.fn(async (key: string) => {
          return mockSchedulesOf(name).delete(key);
        }),
        getJob: jest.fn().mockResolvedValue(undefined),
        clean: jest.fn().mockResolvedValue([]),
        add: jest.fn(
          async (
            jobName: string,
            _data: unknown,
            options: { repeat?: { pattern?: string } },
          ) => {
            if (mockState.failedAddsToCome > 0) {
              mockState.failedAddsToCome--;
              throw new Error(
                "OOM command not allowed when used memory > 'maxmemory'.",
              );
            }

            const pattern: string | undefined = options?.repeat?.pattern;
            const key: string = `${jobName}::::${pattern}`;

            if (pattern) {
              mockSchedulesOf(name).set(key, {
                key,
                name: jobName,
                id: null,
                endDate: null,
                tz: null,
                pattern,
              });
            }

            mockLog.push(`add ${name} ${jobName}`);
            return { repeatJobKey: key };
          },
        ),
        client: Promise.resolve(redis),
        redis,
      };

      mockBullQueues.set(name, instance);

      return instance;
    }),
  };
});

const CLAIM_PREFIX: string = "queue:schedule-claim:Worker:";
const RETIRED_PREFIX: string = "queue:schedule-retired:Worker:";
const MINUTE: number = 60 * 1000;
const PUT_BACK: string = "was missing from Valkey and was added again";

type QueueInternals = {
  repeatableJobs: Record<string, unknown>;
  reconnectGuards: Record<string, unknown>;
  scheduleClaimRefreshTimer: ReturnType<typeof setInterval> | null;
};

const internals: QueueInternals = Queue as unknown as QueueInternals;

function bullQueue(queueName: QueueName): MockBullQueue {
  Queue.getQueue(queueName);
  return mockBullQueues.get(queueName) as MockBullQueue;
}

async function registerCron(
  jobName: string,
  pattern: string,
  queueName: QueueName = QueueName.Worker,
): Promise<void> {
  await Queue.addJob(queueName, jobName, jobName, {}, { scheduleAt: pattern });
}

function isScheduled(queueName: QueueName, jobName: string): boolean {
  return Array.from(mockSchedulesOf(queueName).values()).some(
    (repeatable: RepeatableJob) => {
      return repeatable.name === jobName;
    },
  );
}

// As a FLUSHALL, an eviction or a removal in the queue dashboard does.
function loseSchedule(queueName: QueueName, jobName: string): void {
  for (const [key, repeatable] of Array.from(
    mockSchedulesOf(queueName).entries(),
  )) {
    if (repeatable.name === jobName) {
      mockSchedulesOf(queueName).delete(key);
    }
  }
}

function errorsLogged(): Array<string> {
  return jest.mocked(logger.error).mock.calls.map((call: Array<unknown>) => {
    return String(call[0]);
  });
}

function putBacksLogged(): Array<string> {
  return errorsLogged().filter((message: string) => {
    return message.includes(PUT_BACK);
  });
}

beforeEach(() => {
  internals.repeatableJobs = {};

  if (internals.scheduleClaimRefreshTimer) {
    clearInterval(internals.scheduleClaimRefreshTimer);
  }

  internals.scheduleClaimRefreshTimer = null;
  mockValues.clear();
  mockLog.length = 0;
  mockState.now = Date.UTC(2026, 11, 4, 9, 0, 0);
  mockState.failedAddsToCome = 0;
  mockState.failListing = false;

  for (const schedules of mockSchedules.values()) {
    schedules.clear();
  }

  for (const queue of mockBullQueues.values()) {
    queue.add.mockClear();
  }

  jest.mocked(logger.error).mockClear();
  jest.mocked(logger.info).mockClear();
});

afterAll(() => {
  if (internals.scheduleClaimRefreshTimer) {
    clearInterval(internals.scheduleClaimRefreshTimer);
  }
});

describe("a schedule Valkey lost while the process runs is put back", () => {
  test("deleted with no reconnect, it is added again at the next refresh, and said once at error", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
    bullQueue(QueueName.Worker).add.mockClear();
    mockLog.length = 0;

    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledTimes(1);
    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledWith(
      "Incident:KeepCurrentStateConsistent",
      {},
      expect.objectContaining({
        jobId: "Incident-KeepCurrentStateConsistent",
        repeat: {
          pattern: "* * * * *",
          jobId: "Incident-KeepCurrentStateConsistent",
        },
      }),
    );
    expect(putBacksLogged()).toEqual([
      expect.stringContaining(
        `the schedule of Incident:KeepCurrentStateConsistent ${PUT_BACK}`,
      ),
    ]);
    expect(putBacksLogged()[0]).toContain("Worker");

    // Claimed before it exists again.
    expect(
      mockLog.lastIndexOf("add Worker Incident:KeepCurrentStateConsistent"),
    ).toBeGreaterThan(
      mockLog.lastIndexOf(
        `set ${CLAIM_PREFIX}Incident:KeepCurrentStateConsistent`,
      ),
    );

    // Back in place: nothing more is added, or said.
    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledTimes(1);
    expect(putBacksLogged()).toHaveLength(1);
  });

  test("a schedule Valkey still has is never added again", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    bullQueue(QueueName.Worker).add.mockClear();

    await Queue.refreshScheduleClaims();
    await Queue.refreshScheduleClaims();
    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(putBacksLogged()).toEqual([]);
  });

  test("after a FLUSHALL, every schedule of every Worker queue is back, each said once", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await registerCron(
      "UserOnCallLog:ExecutePendingExecutions",
      "* * * * *",
      QueueName.WorkerCritical,
    );
    await registerCron(
      "StatusPageSubscriber:SendReports",
      "*/5 * * * *",
      QueueName.WorkerNotifications,
    );
    await Queue.refreshScheduleClaims();

    // Every key goes: the schedules and the claims.
    for (const schedules of mockSchedules.values()) {
      schedules.clear();
    }
    mockValues.clear();

    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(
      isScheduled(
        QueueName.WorkerCritical,
        "UserOnCallLog:ExecutePendingExecutions",
      ),
    ).toBe(true);
    expect(
      isScheduled(
        QueueName.WorkerNotifications,
        "StatusPageSubscriber:SendReports",
      ),
    ).toBe(true);
    expect(putBacksLogged()).toHaveLength(3);
  });

  test("within three minutes of the process starting at most: a schedule is looked for from the refresh after it was registered", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");

    // Not there yet, as while the process that registers it still writes it.
    loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
    bullQueue(QueueName.Worker).add.mockClear();

    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(putBacksLogged()).toEqual([]);

    // The next refresh, a minute on, puts it back.
    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(Queue.SCHEDULE_CLAIM_REFRESH_INTERVAL_MS).toBe(MINUTE);
    expect(2 * Queue.SCHEDULE_CLAIM_REFRESH_INTERVAL_MS).toBeLessThan(
      3 * MINUTE,
    );
  });
});

describe("a put-back that fails is tried again", () => {
  test("at the next refresh", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
    mockState.failedAddsToCome = 1;

    await expect(Queue.refreshScheduleClaims()).resolves.toBeUndefined();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(false);
    expect(putBacksLogged()).toEqual([]);
    expect(errorsLogged()).toContainEqual(
      expect.stringContaining(
        "The schedules of Incident:KeepCurrentStateConsistent on queue Worker are missing from Valkey and could not be added again",
      ),
    );

    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(putBacksLogged()).toHaveLength(1);
  });

  test("when it failed as Valkey came back, at the next refresh too", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await Queue.refreshScheduleClaims();

    // Let the reconnect listener attach.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
    mockState.failedAddsToCome = 1;

    await mockReadyHandlers.get(QueueName.Worker)!();

    expect(errorsLogged()).toContain("Error re-adding repeatable job");
    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(false);

    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(putBacksLogged()).toHaveLength(1);
  });

  test("never throws when Valkey cannot list the schedules, and says it could not look", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
    mockState.failListing = true;
    bullQueue(QueueName.Worker).add.mockClear();

    await expect(Queue.refreshScheduleClaims()).resolves.toBeUndefined();

    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(errorsLogged()).toContainEqual(
      expect.stringContaining(
        "Could not read the schedules of the Worker queues from Valkey",
      ),
    );

    mockState.failListing = false;
    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
    ).toBe(true);
  });
});

describe("a schedule let go of on purpose is not added back", () => {
  test("one this process removed by name", async () => {
    await registerCron("SentinelInsight:ScanForInsights", "*/15 * * * *");
    await Queue.refreshScheduleClaims();

    await Queue.removeRepeatableByName(
      QueueName.Worker,
      "SentinelInsight:ScanForInsights",
    );
    bullQueue(QueueName.Worker).add.mockClear();

    await Queue.refreshScheduleClaims();
    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "SentinelInsight:ScanForInsights"),
    ).toBe(false);
    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(putBacksLogged()).toEqual([]);
  });

  test("one the queue's guard no longer wants, which this process lets go of", async () => {
    await registerCron("Incident:KeepCurrentStateConsistent", "* * * * *");
    await registerCron("Retired:ByItsOwner", "*/5 * * * *");
    await Queue.refreshScheduleClaims();

    Queue.setReconnectGuard(QueueName.Worker, async (jobName: string) => {
      return jobName !== "Retired:ByItsOwner";
    });

    try {
      loseSchedule(QueueName.Worker, "Incident:KeepCurrentStateConsistent");
      loseSchedule(QueueName.Worker, "Retired:ByItsOwner");

      await Queue.refreshScheduleClaims();

      expect(
        isScheduled(QueueName.Worker, "Incident:KeepCurrentStateConsistent"),
      ).toBe(true);
      expect(isScheduled(QueueName.Worker, "Retired:ByItsOwner")).toBe(false);

      // Let go of for good: the next refresh does not claim it either.
      mockLog.length = 0;
      await Queue.refreshScheduleClaims();

      expect(mockLog).toEqual([
        `set ${CLAIM_PREFIX}Incident:KeepCurrentStateConsistent`,
      ]);
    } finally {
      // The Worker queue has no guard in production.
      delete internals.reconnectGuards[QueueName.Worker];
    }
  });

  test("one retired while this process registered it comes back once, as before, and is not said missing", async () => {
    await registerCron("SecurityHunts:RunScheduledHunts", "* * * * *");
    await Queue.refreshScheduleClaims();

    // A worker that has no job by the name retired it in the race.
    loseSchedule(QueueName.Worker, "SecurityHunts:RunScheduledHunts");
    mockValues.set(`${RETIRED_PREFIX}SecurityHunts:RunScheduledHunts`, {
      value: "14.0.97",
      expiresAt: mockState.now + 10 * MINUTE,
    });
    bullQueue(QueueName.Worker).add.mockClear();

    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledTimes(1);
    expect(
      isScheduled(QueueName.Worker, "SecurityHunts:RunScheduledHunts"),
    ).toBe(true);
    expect(putBacksLogged()).toEqual([]);
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining(
        "Added the schedule of SecurityHunts:RunScheduledHunts on queue Worker again",
      ),
    );
  });

  test("one marked retired is left to the step that decides about those, never added by this one", async () => {
    await registerCron("SecurityHunts:RunScheduledHunts", "* * * * *");
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Worker, "SecurityHunts:RunScheduledHunts");
    mockValues.set(`${RETIRED_PREFIX}SecurityHunts:RunScheduledHunts`, {
      value: "14.0.97",
      expiresAt: mockState.now + 10 * MINUTE,
    });

    // That step held back here, as when it has not reached the note yet.
    const restoreRetired: jest.SpyInstance = jest
      .spyOn(
        Queue as unknown as { restoreRetiredSchedules: () => Promise<void> },
        "restoreRetiredSchedules",
      )
      .mockResolvedValue(undefined);

    try {
      bullQueue(QueueName.Worker).add.mockClear();
      await Queue.refreshScheduleClaims();

      expect(restoreRetired).toHaveBeenCalled();
      expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
      expect(putBacksLogged()).toEqual([]);
    } finally {
      restoreRetired.mockRestore();
    }
  });
});

describe("a schedule another release holds is left to it", () => {
  test("one another release claims is not added back while it claims it", async () => {
    await registerCron("Monitor:KeepCurrentStateConsistent", "* * * * *");
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Worker, "Monitor:KeepCurrentStateConsistent");

    // A server of 14.0.110 claimed it since this process's last refresh.
    const claimedByNewerRelease: () => void = (): void => {
      mockValues.set(`${CLAIM_PREFIX}Monitor:KeepCurrentStateConsistent`, {
        value: "14.0.110",
        expiresAt: mockState.now + 10 * MINUTE,
      });
    };

    claimedByNewerRelease();
    bullQueue(QueueName.Worker).add.mockClear();
    await Queue.refreshScheduleClaims();

    claimedByNewerRelease();
    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(
      isScheduled(QueueName.Worker, "Monitor:KeepCurrentStateConsistent"),
    ).toBe(false);

    // Once only this release claims it, it is added back.
    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Monitor:KeepCurrentStateConsistent"),
    ).toBe(true);
    expect(putBacksLogged()).toHaveLength(1);
  });

  test("a job a newer release moved to another Worker queue is not put back on the queue it left", async () => {
    await registerCron("Incident:SendOwnerNotifications", "* * * * *");
    await Queue.refreshScheduleClaims();

    // A newer release runs it on WorkerNotifications, and removed this one.
    bullQueue(QueueName.WorkerNotifications);
    loseSchedule(QueueName.Worker, "Incident:SendOwnerNotifications");
    mockSchedulesOf(QueueName.WorkerNotifications).set("moved", {
      key: "moved",
      name: "Incident:SendOwnerNotifications",
      id: null,
      endDate: null,
      tz: null,
      pattern: "* * * * *",
    });
    bullQueue(QueueName.Worker).add.mockClear();

    await Queue.refreshScheduleClaims();

    expect(
      isScheduled(QueueName.Worker, "Incident:SendOwnerNotifications"),
    ).toBe(false);
    expect(bullQueue(QueueName.Worker).add).not.toHaveBeenCalled();
    expect(putBacksLogged()).toEqual([]);
  });

  test("a Workflow schedule is left to its Workflow row", async () => {
    await Queue.addJob(
      QueueName.Workflow,
      "workflow-1",
      "workflow-1",
      {},
      { scheduleAt: "*/5 * * * *" },
    );
    await Queue.refreshScheduleClaims();

    loseSchedule(QueueName.Workflow, "workflow-1");
    bullQueue(QueueName.Workflow).add.mockClear();

    await Queue.refreshScheduleClaims();

    expect(bullQueue(QueueName.Workflow).add).not.toHaveBeenCalled();
  });
});
