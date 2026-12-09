import ObjectID from "Common/Types/ObjectID";

/*
 * AlertEpisode:ResolveInactiveEpisodes (the line-for-line twin of
 * IncidentEpisode:ResolveInactiveEpisodes - keep the two suites symmetric).
 *
 * The job used to read the newest 1,000 open episodes of every project
 * every five minutes - so past 1,000 the older, quiet ones were never
 * resolved - and start every due resolve at once. It now runs
 * EpisodeInactivityResolve over alert episodes, whose own suites pin the
 * paging, the concurrency, the re-read before each resolve, the deadline
 * and the SQL (EpisodeInactivityResolve.test.ts, and
 * EpisodeInactivityResolvePostgres.test.ts on Postgres). This one pins the
 * job's wiring: its schedule, which tables its query names, where the
 * query runs, how it resolves (no user, every member alert with it, saying
 * why), that it hands the engine its deadline - and that it no longer
 * reads episodes or rules through the services one way or another.
 */

type CronHandler = (deadline?: unknown) => Promise<void>;

const mockCapturedJobs: Record<
  string,
  { options: Record<string, unknown>; run: CronHandler }
> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: Record<string, unknown>,
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = { options, run: runFunction };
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

const mockEpisodeQuery: jest.Mock = jest.fn();

/*
 * findBy / findOneBy / findOneById are mocked only to prove the job no
 * longer reads episodes through them.
 */
jest.mock("Common/Server/Services/AlertEpisodeService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
      resolveEpisode: jest.fn(),
      getRepository: jest.fn(() => {
        return { manager: { query: mockEpisodeQuery } };
      }),
    },
  };
});

jest.mock("Common/Server/Services/AlertGroupingRuleService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
    },
  };
});

import AlertEpisodeService from "Common/Server/Services/AlertEpisodeService";
import AlertGroupingRuleService from "Common/Server/Services/AlertGroupingRuleService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "Common/Server/Utils/Episode/EpisodeMembershipLock";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import { EPISODE_RESOLVED_NO_NEW_ALERT } from "Common/Utils/Monitor/StatusChangeNotes";
import { ALERT_EPISODE_RESOLVE_INACTIVE } from "../../../../FeatureSet/Workers/Jobs/AlertEpisode/ResolveInactiveEpisodes";
import {
  EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
  getInactiveEpisodesSql,
} from "../../../../FeatureSet/Workers/Utils/EpisodeInactivityResolve";

const JOB_NAME: string = "AlertEpisode:ResolveInactiveEpisodes";

interface ServiceMock {
  findBy: jest.Mock;
  findOneBy: jest.Mock;
  findOneById: jest.Mock;
}

const episodeService: ServiceMock & { resolveEpisode: jest.Mock } =
  AlertEpisodeService as unknown as ServiceMock & { resolveEpisode: jest.Mock };
const ruleService: ServiceMock =
  AlertGroupingRuleService as unknown as ServiceMock;
const mockedLogger: { error: jest.Mock } = logger as unknown as {
  error: jest.Mock;
};

const EPISODE_ID: string = "cccccccc-0000-4000-8000-000000000001";
const PROJECT_ID: string = "aaaaaaaa-0000-4000-8000-000000000001";

function dueRow(): Record<string, unknown> {
  return {
    episodeId: EPISODE_ID,
    projectId: PROJECT_ID,
    lastMemberAddedAt: new Date(Date.now() - 2 * 60 * 60 * 1000),
    inactivityTimeoutMinutes: 60,
  };
}

function expectNoServiceReads(): void {
  for (const service of [episodeService, ruleService]) {
    expect(service.findBy).not.toHaveBeenCalled();
    expect(service.findOneBy).not.toHaveBeenCalled();
    expect(service.findOneById).not.toHaveBeenCalled();
  }
}

async function runJob(deadline?: JobDeadline): Promise<void> {
  const job: { run: CronHandler } | undefined = mockCapturedJobs[JOB_NAME];

  if (!job) {
    throw new Error(`${JOB_NAME} did not register a cron handler.`);
  }

  await job.run(deadline);
}

beforeEach(() => {
  jest.clearAllMocks();
  mockEpisodeQuery.mockResolvedValue([]);
  episodeService.resolveEpisode.mockResolvedValue(undefined);
});

describe("AlertEpisode:ResolveInactiveEpisodes", () => {
  test("runs every five minutes, one run at a time (RunCron's lock is not opted out of)", () => {
    expect(mockCapturedJobs[JOB_NAME]).toBeDefined();
    expect(mockCapturedJobs[JOB_NAME]!.options).toEqual({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
    });
  });

  test("its query names the alert tables, and runs on the episode repository", async () => {
    expect(ALERT_EPISODE_RESOLVE_INACTIVE.jobName).toBe(JOB_NAME);
    expect(ALERT_EPISODE_RESOLVE_INACTIVE.memberName).toBe("alert");
    expect(ALERT_EPISODE_RESOLVE_INACTIVE.tables).toEqual({
      episodeTable: "AlertEpisode",
      episodeRuleColumn: "alertGroupingRuleId",
      episodeLastMemberAddedColumn: "lastAlertAddedAt",
      ruleTable: "AlertGroupingRule",
    });

    mockEpisodeQuery.mockResolvedValue([{ episodeId: EPISODE_ID }]);

    await expect(
      ALERT_EPISODE_RESOLVE_INACTIVE.query("SELECT 1", [1, 2]),
    ).resolves.toEqual([{ episodeId: EPISODE_ID }]);
    expect(mockEpisodeQuery).toHaveBeenCalledWith("SELECT 1", [1, 2]);
  });

  test("resolves with no user, every alert still open in the episode with it, saying why", async () => {
    const episodeId: ObjectID = new ObjectID(EPISODE_ID);

    await ALERT_EPISODE_RESOLVE_INACTIVE.resolveEpisode(episodeId);

    expect(episodeService.resolveEpisode).toHaveBeenCalledTimes(1);
    expect(episodeService.resolveEpisode).toHaveBeenCalledWith(
      episodeId,
      undefined,
      true,
      EPISODE_RESOLVED_NO_NEW_ALERT,
    );
  });

  test("an episode is read again and resolved holding its alert episode membership lock, the one the grouping engine holds (#13294)", async () => {
    const run: jest.SpyInstance = jest
      .spyOn(EpisodeMembershipLock, "run")
      .mockImplementation((async (data: {
        work: () => Promise<unknown>;
      }): Promise<unknown> => {
        return await data.work();
      }) as never);

    try {
      const episodeId: ObjectID = new ObjectID(EPISODE_ID);
      const result: string =
        await ALERT_EPISODE_RESOLVE_INACTIVE.withEpisodeLock(
          episodeId,
          async (): Promise<string> => {
            return "done";
          },
        );

      expect(result).toBe("done");
      expect(run).toHaveBeenCalledTimes(1);
      expect(run.mock.calls[0]![0]).toMatchObject({
        kind: EpisodeMembershipLockKind.Alert,
        episodeId: episodeId,
      });
    } finally {
      run.mockRestore();
    }
  });

  test("a run reads the due episodes with the engine's query, reads each again, and resolves it", async () => {
    // The first page: one due episode. Its re-read: still due.
    mockEpisodeQuery
      .mockResolvedValueOnce([dueRow()])
      .mockResolvedValueOnce([dueRow()]);

    await runJob();

    expect(mockEpisodeQuery).toHaveBeenCalledTimes(2);

    const [pageSql, pageParams] = mockEpisodeQuery.mock.calls[0] as [
      string,
      Array<unknown>,
    ];
    expect(pageSql).toBe(
      getInactiveEpisodesSql({
        tables: ALERT_EPISODE_RESOLVE_INACTIVE.tables,
        read: "first-page",
      }),
    );
    expect(pageParams).toHaveLength(2);
    expect(pageParams[0]).toBeInstanceOf(Date);
    expect(pageParams[1]).toBe(EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE);

    const [episodeSql, episodeParams] = mockEpisodeQuery.mock.calls[1] as [
      string,
      Array<unknown>,
    ];
    expect(episodeSql).toBe(
      getInactiveEpisodesSql({
        tables: ALERT_EPISODE_RESOLVE_INACTIVE.tables,
        read: "one-episode",
      }),
    );
    expect(episodeParams.slice(1)).toEqual([1, EPISODE_ID]);

    expect(episodeService.resolveEpisode).toHaveBeenCalledTimes(1);
    expect(
      (episodeService.resolveEpisode.mock.calls[0]![0] as ObjectID).toString(),
    ).toBe(EPISODE_ID);

    expectNoServiceReads();
  });

  test("an episode no longer due when read again is not resolved", async () => {
    mockEpisodeQuery
      .mockResolvedValueOnce([dueRow()])
      .mockResolvedValueOnce([]);

    await runJob();

    expect(episodeService.resolveEpisode).not.toHaveBeenCalled();
    expectNoServiceReads();
  });

  test("a run past its deadline reads nothing", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await runJob(deadline);

    expect(mockEpisodeQuery).not.toHaveBeenCalled();
    expect(episodeService.resolveEpisode).not.toHaveBeenCalled();
  });

  test("a failed read is logged, and fails the run - the next run tries again", async () => {
    mockEpisodeQuery.mockRejectedValue(new Error("db connection reset"));

    await expect(runJob()).rejects.toThrow("db connection reset");

    expect(episodeService.resolveEpisode).not.toHaveBeenCalled();
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `${JOB_NAME} - Error: Error: db connection reset`,
      ),
    );
  });

  test("one episode's failed resolve is logged, and the others are still resolved", async () => {
    const otherId: string = "cccccccc-0000-4000-8000-000000000002";

    mockEpisodeQuery.mockImplementation(
      async (_sql: string, params: Array<unknown>) => {
        // A re-read of one episode names it; a page read names none.
        if (params.length === 3) {
          return [{ ...dueRow(), episodeId: params[2] }];
        }
        return [dueRow(), { ...dueRow(), episodeId: otherId }];
      },
    );
    episodeService.resolveEpisode.mockImplementation(
      async (episodeId: ObjectID) => {
        if (episodeId.toString() === EPISODE_ID) {
          throw new Error("could not resolve");
        }
      },
    );

    await expect(runJob()).resolves.toBeUndefined();

    expect(episodeService.resolveEpisode).toHaveBeenCalledTimes(2);
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining(`Error processing episode ${EPISODE_ID}`),
    );
  });
});
