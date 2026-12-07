import SecurityProjectWork, {
  SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
  SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS,
  SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS,
  SECURITY_PROJECT_WORK_TURNS_WINDOW_IN_MS,
  SecurityProjectWorkDefinition,
  SecurityProjectWorkLease,
  SecurityProjectWorkOutcome,
  SecurityProjectWorkTurnsResult,
  UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import Queue, {
  QueueBulkJobInput,
  QueueJob,
} from "../../../../Server/Infrastructure/Queue";
import Redis from "../../../../Server/Infrastructure/Redis";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
  SemaphorePermit,
} from "../../../../Server/Infrastructure/Semaphore";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock` types
 * below must resolve to the @types/jest global namespace, as the jest.fn()
 * and jest.mock() calls do (the SecurityEventConnectionRunExecutor pattern).
 */

/*
 * How the security pipeline spreads its work (SecurityProjectWork, #12148):
 * a cron puts the projects with work due in the pipeline's line in Valkey
 * and queues its turn-takers, one per permit of the pool; a turn-taker
 * takes a permit without waiting, then the projects in line, oldest first,
 * each under its lease (kept between items, so a turn of the same project
 * that another turn-taker starts finds it held), and starts new items only
 * for its time budget. The line is an in-memory sorted set; the queue and
 * the locks are stubbed.
 */

jest.mock("../../../../Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn(), addJobs: jest.fn() },
    QueueName: { Worker: "Worker" },
  };
});
jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: { getClient: jest.fn(), isConnected: jest.fn() },
  };
});
jest.mock("../../../../Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    default: {
      lock: jest.fn(),
      keepLock: jest.fn(),
      release: jest.fn(),
      acquirePermit: jest.fn(),
      releasePermit: jest.fn(),
    },
    // What redis-semaphore throws when no permit is free.
    SemaphoreLockTimeoutError:
      jest.requireActual("redis-semaphore").TimeoutError,
  };
});
jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const WORK: SecurityProjectWorkDefinition = {
  jobName: "DetectionRules:EvaluateProject",
  key: "detection-rules",
  maxConcurrentProjects: 16,
};
const LINE_KEY: string = "security-project-work-line:detection-rules";
const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const PROJECT_C: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NOW: Date = new Date("2026-10-21T12:34:56.000Z");
const MINUTE: number = Math.floor(NOW.getTime() / 60000);

const mutex: SemaphoreMutex = { identifier: "lease" } as SemaphoreMutex;
const permit: SemaphorePermit = { identifier: "permit" } as SemaphorePermit;

const addJob: jest.Mock = Queue.addJob as unknown as jest.Mock;
const addJobs: jest.Mock = Queue.addJobs as unknown as jest.Mock;
const getClient: jest.Mock = Redis.getClient as unknown as jest.Mock;
const isConnected: jest.Mock = Redis.isConnected as unknown as jest.Mock;
const lock: jest.Mock = Semaphore.lock as unknown as jest.Mock;
const keepLock: jest.Mock = Semaphore.keepLock as unknown as jest.Mock;
const release: jest.Mock = Semaphore.release as unknown as jest.Mock;
const acquirePermit: jest.Mock =
  Semaphore.acquirePermit as unknown as jest.Mock;
const releasePermit: jest.Mock =
  Semaphore.releasePermit as unknown as jest.Mock;

/*
 * The line: Valkey's sorted sets, in memory. ZADD NX keeps a member's
 * score; ZPOPMIN takes the lowest score, and of equal scores the lowest
 * member, as Valkey does.
 */
const sortedSets: Map<string, Map<string, number>> = new Map();
let transactions: number = 0;
let lineCommands: Array<Array<unknown>> = [];
let refuseTransaction: Error | null = null;

function setOf(key: string): Map<string, number> {
  let set: Map<string, number> | undefined = sortedSets.get(key);

  if (!set) {
    set = new Map();
    sortedSets.set(key, set);
  }

  return set;
}

function inLine(): Array<string> {
  return Array.from(setOf(LINE_KEY).entries())
    .sort((left: [string, number], right: [string, number]): number => {
      return left[1] - right[1] || (left[0] < right[0] ? -1 : 1);
    })
    .map((entry: [string, number]): string => {
      return entry[0];
    });
}

const client: {
  multi: jest.Mock;
  zpopmin: jest.Mock;
} = {
  multi: jest.fn(() => {
    const queued: Array<() => [Error | null, unknown]> = [];
    const transaction: Record<string, unknown> = {
      zadd: (
        key: string,
        mode: string,
        ...placesAndMembers: Array<unknown>
      ) => {
        lineCommands.push(["zadd", key, mode, ...placesAndMembers]);
        queued.push((): [Error | null, unknown] => {
          let added: number = 0;

          for (
            let index: number = 0;
            index < placesAndMembers.length;
            index += 2
          ) {
            const member: string = String(placesAndMembers[index + 1]);

            if (mode === "NX" && setOf(key).has(member)) {
              continue;
            }

            setOf(key).set(member, Number(placesAndMembers[index]));
            added++;
          }

          return [null, added];
        });
        return transaction;
      },
      expire: (key: string, seconds: number) => {
        lineCommands.push(["expire", key, seconds]);
        queued.push((): [Error | null, unknown] => {
          return [null, 1];
        });
        return transaction;
      },
      zcard: (key: string) => {
        lineCommands.push(["zcard", key]);
        queued.push((): [Error | null, unknown] => {
          return [null, setOf(key).size];
        });
        return transaction;
      },
      exec: async (): Promise<Array<[Error | null, unknown]>> => {
        transactions++;

        if (refuseTransaction) {
          throw refuseTransaction;
        }

        return queued.map((command: () => [Error | null, unknown]) => {
          return command();
        });
      },
    };

    return transaction;
  }),
  zpopmin: jest.fn(async (key: string): Promise<Array<string>> => {
    const lowest: string | undefined =
      key === LINE_KEY ? inLine()[0] : undefined;

    if (!lowest) {
      return [];
    }

    const place: number = setOf(key).get(lowest)!;
    setOf(key).delete(lowest);
    return [lowest, String(place)];
  }),
};

function queuedJobs(): Array<QueueBulkJobInput> {
  return addJobs.mock.calls.flatMap((call: Array<unknown>) => {
    return call[1] as Array<QueueBulkJobInput>;
  });
}

function manyProjects(count: number): Array<ObjectID> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    const hex: string = (index + 1).toString(16).padStart(12, "0");
    return new ObjectID(`aaaaaaaa-aaaa-4aaa-8aaa-${hex}`);
  });
}

// A clock the turns move, for the window and the time budget.
let clock: number = NOW.getTime();
let dateNow: jest.SpyInstance<number, []>;

beforeEach(() => {
  jest.clearAllMocks();
  sortedSets.clear();
  transactions = 0;
  lineCommands = [];
  refuseTransaction = null;
  clock = NOW.getTime();
  dateNow = jest.spyOn(Date, "now").mockImplementation((): number => {
    return clock;
  });

  getClient.mockReturnValue(client);
  isConnected.mockReturnValue(true);
  addJobs.mockResolvedValue([] as never);
  lock.mockResolvedValue(mutex as never);
  keepLock.mockResolvedValue(true as never);
  release.mockResolvedValue(undefined as never);
  acquirePermit.mockResolvedValue(permit as never);
  releasePermit.mockResolvedValue(undefined as never);
});

afterEach(() => {
  dateNow.mockRestore();
});

describe("SecurityProjectWork.enqueueProjects", () => {
  test("puts each project in the pipeline's line once, and queues the turn-takers in one round trip", async () => {
    const lined: number = await SecurityProjectWork.enqueueProjects(
      WORK,
      [PROJECT_A, undefined, PROJECT_B, new ObjectID(PROJECT_A.toString())],
      NOW,
    );

    expect(lined).toBe(2);
    expect(inLine()).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
    // One transaction: the projects, the line's expiry, and how many wait.
    expect(transactions).toBe(1);
    expect(lineCommands).toEqual([
      [
        "zadd",
        LINE_KEY,
        "NX",
        NOW.getTime(),
        PROJECT_A.toString(),
        NOW.getTime(),
        PROJECT_B.toString(),
      ],
      ["expire", LINE_KEY, SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS],
      ["zcard", LINE_KEY],
    ]);

    // Two projects wait: two turn-takers, in one call to the queue.
    expect(addJobs).toHaveBeenCalledTimes(1);
    expect(addJobs.mock.calls[0]?.[0]).toBe("Worker");
    expect(queuedJobs()).toEqual([
      {
        jobId: `detection-rules-turns-0-${MINUTE}`,
        jobName: "DetectionRules:EvaluateProject:Turns",
        // Which turn-taker it is: the projects are in the line, not the job.
        data: { turnTaker: 0 },
        options: {
          attempts: 1,
          /*
           * At most one job per turn-taker waits, however many minutes
           * queue it; one working past the minute has the next run after it.
           */
          deduplication: {
            id: "detection-rules-turns-0",
            keepLastIfActive: true,
          },
        },
      },
      {
        jobId: `detection-rules-turns-1-${MINUTE}`,
        jobName: "DetectionRules:EvaluateProject:Turns",
        data: { turnTaker: 1 },
        options: {
          attempts: 1,
          deduplication: {
            id: "detection-rules-turns-1",
            keepLastIfActive: true,
          },
        },
      },
    ]);
  });

  /*
   * #12148: each project had a queue job of its own every minute, and all
   * but the pool's 16 waited in Worker slots for a permit. Now the pool's
   * turn-takers are queued, and no more.
   */
  test("500 projects due queue 16 turn-takers, the pool's permits, in one round trip: not a job per project", async () => {
    const projects: Array<ObjectID> = manyProjects(500);

    expect(await SecurityProjectWork.enqueueProjects(WORK, projects, NOW)).toBe(
      500,
    );

    // Every job queued, one at a time or together: 500 before #12148.
    expect(addJob.mock.calls.length + queuedJobs().length).toBe(
      WORK.maxConcurrentProjects,
    );
    expect(addJob).not.toHaveBeenCalled();
    expect(addJobs).toHaveBeenCalledTimes(1);
    expect(inLine()).toHaveLength(500);
    expect(
      queuedJobs().map((job: QueueBulkJobInput) => {
        return job.data;
      }),
    ).toEqual(
      Array.from(
        { length: WORK.maxConcurrentProjects },
        (_value: unknown, turnTaker: number) => {
          return { turnTaker };
        },
      ),
    );
  });

  test("2,500 projects are put in line in one transaction, a thousand to a command", async () => {
    await SecurityProjectWork.enqueueProjects(WORK, manyProjects(2500), NOW);

    expect(transactions).toBe(1);
    expect(
      lineCommands
        .filter((command: Array<unknown>) => {
          return command[0] === "zadd";
        })
        .map((command: Array<unknown>) => {
          // The places and projects after the key and NX, two per project.
          return (command.length - 3) / 2;
        }),
    ).toEqual([1000, 1000, 500]);
    expect(inLine()).toHaveLength(2500);
  });

  test("queues no more turn-takers than projects wait", async () => {
    await SecurityProjectWork.enqueueProjects(WORK, manyProjects(3), NOW);

    expect(queuedJobs()).toHaveLength(3);
  });

  test("a project in line already keeps its place, so the one that waited longest goes first", async () => {
    await SecurityProjectWork.enqueueProjects(WORK, [PROJECT_B], NOW);
    await SecurityProjectWork.enqueueProjects(
      WORK,
      [PROJECT_A, PROJECT_B],
      new Date(NOW.getTime() + 60 * 1000),
    );

    expect(setOf(LINE_KEY).get(PROJECT_B.toString())).toBe(NOW.getTime());
    expect(inLine()).toEqual([PROJECT_B.toString(), PROJECT_A.toString()]);
  });

  test("no project due and none in line: nothing is put in line and nothing is queued", async () => {
    expect(
      await SecurityProjectWork.enqueueProjects(WORK, [undefined], NOW),
    ).toBe(0);

    expect(lineCommands).toEqual([
      ["expire", LINE_KEY, SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS],
      ["zcard", LINE_KEY],
    ]);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("no project due, but three a turn-taker's window left in line: three turn-takers are queued for them", async () => {
    setOf(LINE_KEY).set(PROJECT_A.toString(), NOW.getTime() - 60000);
    setOf(LINE_KEY).set(PROJECT_B.toString(), NOW.getTime() - 60000);
    setOf(LINE_KEY).set(PROJECT_C.toString(), NOW.getTime() - 60000);

    expect(await SecurityProjectWork.enqueueProjects(WORK, [], NOW)).toBe(0);

    expect(queuedJobs()).toHaveLength(3);
  });

  test("Valkey not connected: the cron fails, so the failure is seen, and nothing is queued", async () => {
    isConnected.mockReturnValue(false);

    await expect(
      SecurityProjectWork.enqueueProjects(WORK, [PROJECT_A], NOW),
    ).rejects.toThrow("Valkey is not connected");
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("a transaction Valkey refuses fails the cron, and nothing is queued", async () => {
    refuseTransaction = new Error("READONLY You can't write against a replica");

    await expect(
      SecurityProjectWork.enqueueProjects(WORK, [PROJECT_A], NOW),
    ).rejects.toThrow("READONLY");
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("a queue that refuses the turn-takers fails the cron; the projects stay in line for the next minute", async () => {
    addJobs.mockRejectedValue(new Error("Valkey is down") as never);

    await expect(
      SecurityProjectWork.enqueueProjects(WORK, [PROJECT_A], NOW),
    ).rejects.toThrow("Valkey is down");
    expect(inLine()).toEqual([PROJECT_A.toString()]);
  });

  test("a turn-taker's job id names the work, the turn-taker and the minute", () => {
    expect(SecurityProjectWork.turnsJobIdOf(WORK, 3, NOW)).toBe(
      `detection-rules-turns-3-${MINUTE}`,
    );
    // The same minute, the same id; the next minute, a new one.
    expect(
      SecurityProjectWork.turnsJobIdOf(WORK, 3, new Date(NOW.getTime() + 3000)),
    ).toBe(SecurityProjectWork.turnsJobIdOf(WORK, 3, NOW));
    expect(
      SecurityProjectWork.turnsJobIdOf(
        WORK,
        3,
        new Date(NOW.getTime() + 60000),
      ),
    ).not.toBe(SecurityProjectWork.turnsJobIdOf(WORK, 3, NOW));
  });
});

describe("SecurityProjectWork.lineUpJob", () => {
  test("a project's own turn, queued by a server not yet updated, puts its project in line", async () => {
    await SecurityProjectWork.lineUpJob(
      WORK,
      { data: { projectId: PROJECT_A.toString() } } as unknown as QueueJob,
      NOW,
    );

    expect(inLine()).toEqual([PROJECT_A.toString()]);
    expect(queuedJobs()).toHaveLength(1);
    expect(lock).not.toHaveBeenCalled();
    expect(acquirePermit).not.toHaveBeenCalled();
  });

  test("refuses a payload without a project id", async () => {
    await expect(
      SecurityProjectWork.lineUpJob(WORK, { data: {} } as unknown as QueueJob),
    ).rejects.toThrow("A valid project ID is required.");
    expect(client.multi).not.toHaveBeenCalled();
  });
});

describe("SecurityProjectWork.projectIdOfJob", () => {
  test("reads the project from the job's payload", () => {
    expect(
      SecurityProjectWork.projectIdOfJob({
        data: { projectId: PROJECT_A.toString() },
      } as unknown as QueueJob).toString(),
    ).toBe(PROJECT_A.toString());
  });

  test.each([
    ["no job", undefined],
    ["no payload", {}],
    ["no project", { data: {} }],
    ["a project that is not an id", { data: { projectId: "not-an-id" } }],
    ["a project that is not a string", { data: { projectId: 42 } }],
  ])("refuses %s", (_label: string, job: unknown) => {
    expect(() => {
      SecurityProjectWork.projectIdOfJob(job as QueueJob | undefined);
    }).toThrow("A valid project ID is required.");
  });
});

describe("SecurityProjectWork.runTurns", () => {
  async function lineUp(...projects: Array<ObjectID>): Promise<void> {
    await SecurityProjectWork.enqueueProjects(WORK, projects, NOW);
    jest.clearAllMocks();
  }

  function turnsOf(turn: jest.Mock): Array<string> {
    return turn.mock.calls.map((call: Array<unknown>) => {
      return String(call[0]);
    });
  }

  test("takes a permit without waiting, then each project in line, oldest first, under its lease, and gives everything back", async () => {
    await lineUp(PROJECT_A, PROJECT_B);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      // The permit is held while the turns run.
      expect(releasePermit).not.toHaveBeenCalled();
    });

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn);

    expect(result).toEqual({ hasPermit: true, turns: 2, busy: 0 });
    expect(turnsOf(turn)).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
    expect(acquirePermit).toHaveBeenCalledTimes(1);
    expect(acquirePermit).toHaveBeenCalledWith(
      expect.objectContaining({
        namespace: "detection-rules-permit",
        key: "projects",
        limit: 16,
        lockTimeout: SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
        // One try: a turn-taker never waits for a permit in its Worker slot (#12148).
        acquireAttemptsLimit: 1,
      }),
    );
    expect(acquirePermit.mock.calls[0]?.[0]).not.toHaveProperty(
      "acquireTimeout",
    );
    expect(acquirePermit.mock.calls[0]?.[0]).not.toHaveProperty(
      "retryInterval",
    );
    expect(lock).toHaveBeenCalledTimes(2);
    expect(lock).toHaveBeenNthCalledWith(1, {
      namespace: "detection-rules-lease",
      key: PROJECT_A.toString(),
      lockTimeout: SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
      acquireAttemptsLimit: 1,
      refreshInterval: 0,
    });
    expect(release).toHaveBeenCalledTimes(2);
    expect(releasePermit).toHaveBeenCalledTimes(1);
    expect(releasePermit).toHaveBeenCalledWith(permit);
    expect(inLine()).toEqual([]);
  });

  test("a turn-taker no permit is left for ends at once: it takes no project, and the line waits", async () => {
    await lineUp(PROJECT_A);
    acquirePermit.mockRejectedValue(
      new SemaphoreLockTimeoutError(
        "Acquire semaphore detection-rules-permit-projects timeout",
      ) as never,
    );
    const turn: jest.Mock = jest.fn();

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn);

    expect(result).toEqual({ hasPermit: false, turns: 0, busy: 0 });
    expect(acquirePermit).toHaveBeenCalledTimes(1);
    expect(client.zpopmin).not.toHaveBeenCalled();
    expect(lock).not.toHaveBeenCalled();
    expect(turn).not.toHaveBeenCalled();
    expect(inLine()).toEqual([PROJECT_A.toString()]);
  });

  test("a permit Valkey cannot be asked for fails the job, so the failure is seen, and the line waits", async () => {
    await lineUp(PROJECT_A);
    acquirePermit.mockRejectedValue(
      new Error("Redis client is not connected") as never,
    );
    const turn: jest.Mock = jest.fn();

    await expect(SecurityProjectWork.runTurns(WORK, turn)).rejects.toThrow(
      "Redis client is not connected",
    );
    expect(turn).not.toHaveBeenCalled();
    expect(inLine()).toEqual([PROJECT_A.toString()]);
  });

  test("with nothing in line, a turn-taker gives its permit back and ends", async () => {
    const turn: jest.Mock = jest.fn();

    expect(await SecurityProjectWork.runTurns(WORK, turn)).toEqual({
      hasPermit: true,
      turns: 0,
      busy: 0,
    });
    expect(turn).not.toHaveBeenCalled();
    expect(releasePermit).toHaveBeenCalledWith(permit);
  });

  test("a project another job holds is left to it, and the next one is taken", async () => {
    await lineUp(PROJECT_A, PROJECT_B);
    lock.mockRejectedValueOnce(new Error("lock is held") as never);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      // Nothing to do.
    });

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn);

    expect(result).toEqual({ hasPermit: true, turns: 1, busy: 1 });
    expect(turnsOf(turn)).toEqual([PROJECT_B.toString()]);
  });

  test("a project whose turn throws does not stop the rest: the errors are the job's, after the permit and the lease are given back", async () => {
    await lineUp(PROJECT_A, PROJECT_B, PROJECT_C);
    const turn: jest.Mock = jest.fn(
      async (projectId: ObjectID): Promise<void> => {
        if (projectId.toString() === PROJECT_A.toString()) {
          throw new Error("ClickHouse is down");
        }
      },
    );

    await expect(SecurityProjectWork.runTurns(WORK, turn)).rejects.toThrow(
      `DetectionRules:EvaluateProject: 1 project turn(s) failed - project ${PROJECT_A.toString()}: ClickHouse is down`,
    );

    expect(turnsOf(turn)).toEqual([
      PROJECT_A.toString(),
      PROJECT_B.toString(),
      PROJECT_C.toString(),
    ]);
    expect(release).toHaveBeenCalledTimes(3);
    expect(releasePermit).toHaveBeenCalledWith(permit);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(PROJECT_A.toString()),
    );
  });

  test("when every turn fails - ClickHouse is down - each project is tried once, and the job's error names ten and counts the rest", async () => {
    const projects: Array<ObjectID> = manyProjects(12);
    await lineUp(...projects);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      throw new Error("ClickHouse is down");
    });

    let failure: Error | null = null;

    try {
      await SecurityProjectWork.runTurns(WORK, turn);
    } catch (error) {
      failure = error as Error;
    }

    expect(turn).toHaveBeenCalledTimes(12);
    expect(failure?.message).toContain("12 project turn(s) failed");
    expect(failure?.message).toContain(
      `project ${projects[9]!.toString()}: ClickHouse is down`,
    );
    expect(failure?.message).not.toContain(projects[10]!.toString());
    expect(failure?.message).toMatch(/; and 2 more$/);
    expect(logger.error).toHaveBeenCalledTimes(12);
    expect(releasePermit).toHaveBeenCalledWith(permit);
  });

  test("takes projects only for its window: what is left waits for the next minute's turn-takers", async () => {
    await lineUp(PROJECT_A, PROJECT_B, PROJECT_C);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      clock += 30 * 1000;
    });

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn);

    // At 0 and 30 seconds; at 60 the window of 55 is over.
    expect(SECURITY_PROJECT_WORK_TURNS_WINDOW_IN_MS).toBe(55 * 1000);
    expect(result.turns).toBe(2);
    expect(inLine()).toEqual([PROJECT_C.toString()]);
  });

  test("one turn-taker with five-second turns takes eleven projects in its window: the pool is not idle while projects wait", async () => {
    const projects: Array<ObjectID> = manyProjects(20);
    await lineUp(...projects);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      clock += 5 * 1000;
    });

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn);

    expect(result.turns).toBe(11);
    expect(inLine()).toHaveLength(9);
  });

  test("its turns share one time budget, from when the turn-taker started", async () => {
    await lineUp(PROJECT_A, PROJECT_B, PROJECT_C);
    const timeLeft: Array<boolean> = [];
    const turn: jest.Mock = jest.fn(
      async (_projectId: ObjectID, lease: SecurityProjectWorkLease) => {
        timeLeft.push(lease.hasTimeLeft());
        clock += 40 * 1000;
        timeLeft.push(lease.hasTimeLeft());
      },
    );

    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(WORK, turn, {
        windowInMs: 10 * 60 * 1000,
        timeBudgetInMs: 60 * 1000,
      });

    // A's turn starts at 0, B's at 40 and runs out at 60; C is not started at 80.
    expect(result.turns).toBe(2);
    expect(timeLeft).toEqual([true, true, true, false]);
    expect(inLine()).toEqual([PROJECT_C.toString()]);
    expect(SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS).toBe(4 * 60 * 1000);
  });

  test("what is in line and is not a project id is dropped, and the next project taken", async () => {
    setOf(LINE_KEY).set("not-a-project", 1);
    await lineUp(PROJECT_A);
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      // Nothing to do.
    });

    expect((await SecurityProjectWork.runTurns(WORK, turn)).turns).toBe(1);
    expect(turnsOf(turn)).toEqual([PROJECT_A.toString()]);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("not-a-project"),
    );
  });

  test("a line Valkey cannot read fails the job, and the permit is given back", async () => {
    await lineUp(PROJECT_A);
    client.zpopmin.mockRejectedValueOnce(
      new Error("Connection is closed.") as never,
    );

    await expect(SecurityProjectWork.runTurns(WORK, jest.fn())).rejects.toThrow(
      "Connection is closed.",
    );
    expect(releasePermit).toHaveBeenCalledWith(permit);
  });
});

describe("SecurityProjectWork.runForProject", () => {
  test("takes the project's lease, runs the turn, and gives it back", async () => {
    const turn: jest.Mock = jest.fn(async (): Promise<void> => {
      // The lease is held while the turn runs.
      expect(release).not.toHaveBeenCalled();
    });

    const outcome: SecurityProjectWorkOutcome =
      await SecurityProjectWork.runForProject(
        WORK,
        PROJECT_A,
        turn as unknown as (lease: SecurityProjectWorkLease) => Promise<void>,
      );

    expect(outcome).toBe("Done");
    expect(turn).toHaveBeenCalledTimes(1);
    expect(lock).toHaveBeenCalledWith({
      namespace: "detection-rules-lease",
      key: PROJECT_A.toString(),
      lockTimeout: SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
      acquireAttemptsLimit: 1,
      // Held only while kept: a job that stops keeping it lets go.
      refreshInterval: 0,
    });
    // The permit is the turn-taker's, not the turn's.
    expect(acquirePermit).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledWith(mutex);
  });

  test("a project whose lease another job holds is left to it", async () => {
    lock.mockRejectedValue(new Error("lock is held") as never);
    const turn: jest.Mock = jest.fn();

    const outcome: SecurityProjectWorkOutcome =
      await SecurityProjectWork.runForProject(
        WORK,
        PROJECT_A,
        turn as unknown as (lease: SecurityProjectWorkLease) => Promise<void>,
      );

    expect(outcome).toBe("Busy");
    expect(turn).not.toHaveBeenCalled();
    expect(release).not.toHaveBeenCalled();
  });

  test("a turn that throws still gives the lease back, and the error is the caller's", async () => {
    await expect(
      SecurityProjectWork.runForProject(
        WORK,
        PROJECT_A,
        async (): Promise<void> => {
          throw new Error("ClickHouse is down");
        },
      ),
    ).rejects.toThrow("ClickHouse is down");

    expect(release).toHaveBeenCalledWith(mutex);
  });

  test("giving back what Valkey already let go of is not an error", async () => {
    release.mockRejectedValue(new Error("lock was lost") as never);

    await expect(
      SecurityProjectWork.runForProject(
        WORK,
        PROJECT_A,
        async (): Promise<void> => {
          // Nothing to do.
        },
      ),
    ).resolves.toBe("Done");
  });

  test("the lease is kept by re-asserting the lock, and a lost lease ends the turn", async () => {
    keepLock
      .mockResolvedValueOnce(true as never)
      .mockResolvedValueOnce(false as never);
    const seen: Array<{ kept: boolean; timeLeft: boolean }> = [];

    await SecurityProjectWork.runForProject(
      WORK,
      PROJECT_A,
      async (lease: SecurityProjectWorkLease): Promise<void> => {
        for (let item: number = 0; item < 3; item++) {
          const kept: boolean = await lease.keep();
          seen.push({ kept, timeLeft: lease.hasTimeLeft() });
        }
      },
    );

    expect(keepLock).toHaveBeenCalledWith(mutex);
    expect(seen).toEqual([
      { kept: true, timeLeft: true },
      { kept: false, timeLeft: false },
      // Once lost, it stays lost: Valkey is not asked again.
      { kept: false, timeLeft: false },
    ]);
    expect(keepLock).toHaveBeenCalledTimes(2);
  });

  test("a lease that cannot be vouched for is lost", async () => {
    keepLock.mockRejectedValue(
      new Error("Redis client is not connected") as never,
    );
    let kept: boolean | null = null;

    await SecurityProjectWork.runForProject(
      WORK,
      PROJECT_A,
      async (lease: SecurityProjectWorkLease): Promise<void> => {
        kept = await lease.keep();
      },
    );

    expect(kept).toBe(false);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a turn starts new items only for its time budget", async () => {
    let withBudget: boolean | null = null;
    let withoutBudget: boolean | null = null;

    await SecurityProjectWork.runForProject(
      WORK,
      PROJECT_A,
      async (lease: SecurityProjectWorkLease): Promise<void> => {
        withBudget = lease.hasTimeLeft();
      },
      { timeBudgetInMs: 60 * 1000 },
    );
    await SecurityProjectWork.runForProject(
      WORK,
      PROJECT_A,
      async (lease: SecurityProjectWorkLease): Promise<void> => {
        withoutBudget = lease.hasTimeLeft();
      },
      { timeBudgetInMs: 0 },
    );

    expect(withBudget).toBe(true);
    expect(withoutBudget).toBe(false);
  });

  test("work done outside a project job is never stopped", async () => {
    await expect(UNLIMITED_SECURITY_PROJECT_WORK_LEASE.keep()).resolves.toBe(
      true,
    );
    expect(UNLIMITED_SECURITY_PROJECT_WORK_LEASE.hasTimeLeft()).toBe(true);
  });
});
