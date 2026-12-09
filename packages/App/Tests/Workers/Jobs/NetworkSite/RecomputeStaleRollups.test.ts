import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import NetworkSiteRollupQueue from "Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * NetworkSite:RecomputeStaleRollups - the cron backstop for the network site
 * rollups no event recomputes: a device going stale changes a site's answer
 * with nothing but the passage of time.
 *
 * What is pinned here (issues #8103, #12526 and #12374):
 *
 *   - ONE SWEEP AT A TIME. RunCron runs one copy of the job at a time
 *     (CronLock), and the job keeps its own Redis mutex beside that lease:
 *     the lease lapses half a minute past the time limit even while an await
 *     of the run has not returned, and two runs recomputing one site can
 *     leave two open timeline rows for one transition. Taken without
 *     queueing, released even when the sweep throws; a held lock skips the
 *     tick.
 *   - THE SWEEP ROLLS NO SITE UP ITSELF. It marks each project's due sites
 *     due for the project's rollup job (NetworkSiteRollupQueue), which rolls
 *     them up a few seconds later, one job at a time per project: a sweep
 *     that rolled a site up while the job did could write its transition
 *     twice, and open a second alert that orphaned the first.
 *   - A PROJECT WHOSE SITES CANNOT BE MARKED has them rolled up here, each by
 *     itself, the longest due first; one broken site never starves the rest.
 *   - A SWEEP STOPS AT ITS DEADLINE, between projects and between the sites
 *     it rolls up itself: its time limit, or its lease lost. The sites it did
 *     not reach are still due and lead the next sweep.
 *   - ONLY THE SITES DUE (#12374): those never rolled up first, then those
 *     whose next rollup is due (NetworkSiteService.findSitesDueForRollup),
 *     at most 500, as of the sweep's start. It used to take every site not
 *     rolled up in ten minutes.
 *   - EACH BY ITSELF (#12374): the job rolls each up without the sites above
 *     it, which read the same subtree and are due by the same moment on
 *     their own - not the estate's root, over every device, on every run.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCronOptions: Record<string, unknown> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCronOptions[jobName] = options;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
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

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    SemaphoreLockTimeoutError: class SemaphoreLockTimeoutError extends Error {},
    default: {
      lock: jest.fn(),
      release: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkSiteService", () => {
  return {
    __esModule: true,
    default: {
      findSitesDueForRollup: jest.fn(),
      recomputeRollupForSite: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue", () => {
  return {
    __esModule: true,
    default: {
      markDue: jest.fn(),
    },
  };
});

// Imported for its side effect: the RunCron mock above records the handler.
import "../../../../FeatureSet/Workers/Jobs/NetworkSite/RecomputeStaleRollups";

const JOB_NAME: string = "NetworkSite:RecomputeStaleRollups";

const siteService: {
  findSitesDueForRollup: jest.Mock;
  recomputeRollupForSite: jest.Mock;
} = NetworkSiteService as unknown as {
  findSitesDueForRollup: jest.Mock;
  recomputeRollupForSite: jest.Mock;
};
const rollupQueue: { markDue: jest.Mock } =
  NetworkSiteRollupQueue as unknown as {
    markDue: jest.Mock;
  };
const semaphore: { lock: jest.Mock; release: jest.Mock } =
  Semaphore as unknown as { lock: jest.Mock; release: jest.Mock };
const mockedLogger: { error: jest.Mock; debug: jest.Mock } =
  logger as unknown as { error: jest.Mock; debug: jest.Mock };

const SWEEP_MUTEX: SemaphoreMutex = {
  identifier: "network-site-rollup-sweep",
} as unknown as SemaphoreMutex;

const NEVER_ROLLED_UP_ID: string = "11111111-1111-4111-8111-111111111111";
const DUE_A_ID: string = "22222222-2222-4222-8222-222222222222";
const DUE_B_ID: string = "33333333-3333-4333-8333-333333333333";

const PROJECT_A_ID: string = "aaaaaaaa-0000-4000-8000-000000000001";
const PROJECT_B_ID: string = "bbbbbbbb-0000-4000-8000-000000000002";

// A site as the sweep selects it: its id and its project (none for null).
function site(
  id: string,
  projectId: string | null = PROJECT_A_ID,
): NetworkSite {
  const value: NetworkSite = new NetworkSite(new ObjectID(id));

  if (projectId) {
    value.projectId = new ObjectID(projectId);
  }

  return value;
}

/*
 * The sites the service says are due, in its order: those never rolled up,
 * then the longest due. `answers` is [neverRolledUp, due].
 */
function sitePages(answers: [Array<NetworkSite>, Array<NetworkSite>]): void {
  siteService.findSitesDueForRollup.mockResolvedValueOnce([
    ...answers[0],
    ...answers[1],
  ]);
}

// Three sites of one project.
function threeSites(): void {
  sitePages([[site(NEVER_ROLLED_UP_ID)], [site(DUE_A_ID), site(DUE_B_ID)]]);
}

// The never-rolled-up site and the second due one in project B, the other in A.
function threeSitesOfTwoProjects(): void {
  sitePages([
    [site(NEVER_ROLLED_UP_ID, PROJECT_B_ID)],
    [site(DUE_A_ID, PROJECT_A_ID), site(DUE_B_ID, PROJECT_B_ID)],
  ]);
}

function recomputedSiteIds(): Array<string> {
  return siteService.recomputeRollupForSite.mock.calls.map(
    (call: Array<unknown>): string => {
      return (call[0] as ObjectID).toString();
    },
  );
}

// Each mark, as "project: site, site".
function markedDue(): Array<string> {
  return rollupQueue.markDue.mock.calls.map((call: Array<unknown>): string => {
    const data: { projectId: ObjectID; siteIds: Array<ObjectID> } = call[0] as {
      projectId: ObjectID;
      siteIds: Array<ObjectID>;
    };

    return `${data.projectId.toString()}: ${data.siteIds
      .map((siteId: ObjectID): string => {
        return siteId.toString();
      })
      .join(", ")}`;
  });
}

// The queue cannot take this project's sites.
function cannotMark(projectId: string): void {
  rollupQueue.markDue.mockImplementation(
    async (data: { projectId: ObjectID }): Promise<boolean> => {
      return data.projectId.toString() !== projectId;
    },
  );
}

async function runSweep(deadline?: JobDeadline): Promise<void> {
  await mockCapturedJobs[JOB_NAME]!(deadline);
}

beforeEach(() => {
  jest.clearAllMocks();
  semaphore.lock.mockResolvedValue(SWEEP_MUTEX);
  semaphore.release.mockResolvedValue(undefined);
  siteService.findSitesDueForRollup.mockResolvedValue([]);
  siteService.recomputeRollupForSite.mockResolvedValue(undefined);
  rollupQueue.markDue.mockResolvedValue(true);
});

describe("the job is registered", () => {
  it("runs every five minutes, never on startup", () => {
    expect(typeof mockCapturedJobs[JOB_NAME]).toBe("function");
    expect(mockCronOptions[JOB_NAME]).toMatchObject({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
    });
  });
});

describe("one sweep at a time", () => {
  it("takes its own sweep lock without queueing behind another, and releases it", async () => {
    threeSites();

    await runSweep(new JobDeadline());

    expect(semaphore.lock).toHaveBeenCalledTimes(1);
    expect(semaphore.lock).toHaveBeenCalledWith(
      expect.objectContaining({
        key: JOB_NAME,
        namespace: "Workers.Cron",
        acquireAttemptsLimit: 1,
      }),
    );
    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
    expect(rollupQueue.markDue).toHaveBeenCalledTimes(1);
  });

  /*
   * The lock outlives the job's four-minute time limit: redis-semaphore
   * refreshes it for as long as the run lasts, so a run whose await outlived
   * the limit keeps a second sweep out, which the run's lease alone does not.
   */
  it("holds its lock for longer than the job's time limit", async () => {
    await runSweep();

    const lockTimeout: number = (
      semaphore.lock.mock.calls[0]![0] as { lockTimeout: number }
    ).lockTimeout;

    expect(lockTimeout).toBeGreaterThan(4 * 60 * 1000);
  });

  it("does nothing at all when another sweep holds the lock", async () => {
    semaphore.lock.mockRejectedValue(
      new SemaphoreLockTimeoutError("already held"),
    );

    await runSweep(new JobDeadline());

    expect(siteService.findSitesDueForRollup).not.toHaveBeenCalled();
    expect(rollupQueue.markDue).not.toHaveBeenCalled();
    expect(siteService.recomputeRollupForSite).not.toHaveBeenCalled();
    expect(semaphore.release).not.toHaveBeenCalled();
  });

  /*
   * Valkey not answering is no sweep in flight: the run marked no site, and
   * ends as failed rather than as a run that went fine (#13050).
   */
  it("fails the run, naming the job and its lock, when the lock cannot be taken for any other reason", async () => {
    semaphore.lock.mockRejectedValue(
      new Error("Redis client is not connected"),
    );

    await expect(runSweep(new JobDeadline())).rejects.toThrow(
      "NetworkSite:RecomputeStaleRollups: could not take the sweep lock in Valkey, so this run did none of its work: Redis client is not connected",
    );

    expect(siteService.findSitesDueForRollup).not.toHaveBeenCalled();
    expect(rollupQueue.markDue).not.toHaveBeenCalled();
    expect(semaphore.release).not.toHaveBeenCalled();
  });

  it("releases the lock even when the sweep throws", async () => {
    siteService.findSitesDueForRollup.mockRejectedValue(
      new Error("database is on fire"),
    );

    await expect(runSweep()).rejects.toThrow("database is on fire");

    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
  });
});

describe("which sites a sweep marks due, and for which job", () => {
  it("asks only for the sites due, at most 500, as of when it starts, and marks them in that order", async () => {
    threeSites();

    const before: number = Date.now();
    await runSweep();
    const after: number = Date.now();

    expect(siteService.findSitesDueForRollup).toHaveBeenCalledTimes(1);

    const asked: { limit: number; now: Date } = siteService
      .findSitesDueForRollup.mock.calls[0]![0] as {
      limit: number;
      now: Date;
    };

    expect(asked.limit).toBe(500);
    expect(asked.now).toBeInstanceOf(Date);
    expect(asked.now.getTime()).toBeGreaterThanOrEqual(before);
    expect(asked.now.getTime()).toBeLessThanOrEqual(after);

    expect(markedDue()).toEqual([
      `${PROJECT_A_ID}: ${NEVER_ROLLED_UP_ID}, ${DUE_A_ID}, ${DUE_B_ID}`,
    ]);
  });

  it("marks each project's sites due once, the longest due first, the projects in the order their first site comes", async () => {
    threeSitesOfTwoProjects();

    await runSweep();

    expect(markedDue()).toEqual([
      `${PROJECT_B_ID}: ${NEVER_ROLLED_UP_ID}, ${DUE_B_ID}`,
      `${PROJECT_A_ID}: ${DUE_A_ID}`,
    ]);
  });

  /*
   * The regression of #12526: the sweep rolled each due site up itself,
   * beside the project's rollup job, and the two could roll one site up at
   * once.
   */
  it("marks each site to be rolled up by itself, not with the sites above it", async () => {
    threeSitesOfTwoProjects();

    await runSweep();

    expect(rollupQueue.markDue).toHaveBeenCalledTimes(2);

    for (const call of rollupQueue.markDue.mock.calls) {
      expect((call[0] as { alone?: boolean }).alone).toBe(true);
    }
  });

  it("rolls no site up itself: the project's rollup job does", async () => {
    threeSitesOfTwoProjects();

    await runSweep();

    expect(rollupQueue.markDue).toHaveBeenCalledTimes(2);
    expect(siteService.recomputeRollupForSite).not.toHaveBeenCalled();
  });

  it("marks nothing when no site is due", async () => {
    await runSweep();

    expect(rollupQueue.markDue).not.toHaveBeenCalled();
    expect(siteService.recomputeRollupForSite).not.toHaveBeenCalled();
    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
  });
});

describe("a project whose sites cannot be marked due", () => {
  it("has its sites rolled up here, the longest due first, and leaves the other projects' to their jobs", async () => {
    threeSitesOfTwoProjects();
    cannotMark(PROJECT_B_ID);

    await runSweep();

    expect(rollupQueue.markDue).toHaveBeenCalledTimes(2);
    expect(recomputedSiteIds()).toEqual([NEVER_ROLLED_UP_ID, DUE_B_ID]);
  });

  it("rolls a site with no project up here", async () => {
    sitePages([[site(NEVER_ROLLED_UP_ID, null)], [site(DUE_A_ID)]]);

    await runSweep();

    expect(markedDue()).toEqual([`${PROJECT_A_ID}: ${DUE_A_ID}`]);
    expect(recomputedSiteIds()).toEqual([NEVER_ROLLED_UP_ID]);
  });

  it("keeps rolling the rest up after one site fails", async () => {
    threeSites();
    cannotMark(PROJECT_A_ID);
    siteService.recomputeRollupForSite
      .mockRejectedValueOnce(new Error("this site is broken"))
      .mockResolvedValue(undefined);

    await expect(runSweep()).resolves.toBeUndefined();

    expect(siteService.recomputeRollupForSite).toHaveBeenCalledTimes(3);
    expect(mockedLogger.error).toHaveBeenCalledTimes(1);
  });
});

describe("a sweep stops at its deadline", () => {
  /*
   * The time limit ran out while the first project was marked: the sweep
   * stops before the next one and releases its lock; the sites it did not
   * reach are still due, the longest due first, so they lead the next sweep.
   */
  it("stops before the next project once the deadline has passed, and leaves the rest", async () => {
    threeSitesOfTwoProjects();

    const deadline: JobDeadline = new JobDeadline();

    rollupQueue.markDue.mockImplementationOnce(async (): Promise<boolean> => {
      deadline.end();
      return true;
    });

    await runSweep(deadline);

    expect(markedDue()).toEqual([
      `${PROJECT_B_ID}: ${NEVER_ROLLED_UP_ID}, ${DUE_B_ID}`,
    ]);
    expect(siteService.recomputeRollupForSite).not.toHaveBeenCalled();
    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
    expect(
      mockedLogger.debug.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes("the run's deadline has passed");
      }),
    ).toBe(true);
  });

  // A run whose lease was lost has its deadline ended (CronLock).
  it("stops the same way when the run's lease was lost", async () => {
    threeSitesOfTwoProjects();

    const deadline: JobDeadline = new JobDeadline();

    rollupQueue.markDue.mockImplementationOnce(async (): Promise<boolean> => {
      deadline.end(new Error(`${JOB_NAME} stopped: its lock lapsed.`));
      return true;
    });

    await runSweep(deadline);

    expect(rollupQueue.markDue).toHaveBeenCalledTimes(1);
  });

  it("marks nothing when its deadline passed before it started", async () => {
    threeSites();

    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await runSweep(deadline);

    expect(rollupQueue.markDue).not.toHaveBeenCalled();
    expect(siteService.recomputeRollupForSite).not.toHaveBeenCalled();
    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
  });

  it("stops once it has spent most of its time limit, even before the deadline", async () => {
    threeSitesOfTwoProjects();

    const start: number = Date.now();
    const now: jest.SpyInstance = jest.spyOn(Date, "now");
    now.mockReturnValue(start);

    rollupQueue.markDue.mockImplementationOnce(async (): Promise<boolean> => {
      // Past four fifths of the four-minute time limit.
      now.mockReturnValue(start + 3.5 * 60 * 1000);
      return true;
    });

    try {
      await runSweep(new JobDeadline());
    } finally {
      now.mockRestore();
    }

    expect(rollupQueue.markDue).toHaveBeenCalledTimes(1);
    expect(
      mockedLogger.debug.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes("out of time for this sweep");
      }),
    ).toBe(true);
  });

  it("stops between the sites it rolls up itself once the deadline has passed", async () => {
    threeSites();
    cannotMark(PROJECT_A_ID);

    const deadline: JobDeadline = new JobDeadline();

    siteService.recomputeRollupForSite.mockImplementationOnce(
      async (): Promise<void> => {
        deadline.end();
      },
    );

    await runSweep(deadline);

    expect(recomputedSiteIds()).toEqual([NEVER_ROLLED_UP_ID]);
    expect(semaphore.release).toHaveBeenCalledWith(SWEEP_MUTEX);
  });
});
