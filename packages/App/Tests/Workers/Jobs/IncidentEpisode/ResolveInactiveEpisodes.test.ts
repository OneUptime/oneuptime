import ObjectID from "Common/Types/ObjectID";

/*
 * IncidentEpisode:ResolveInactiveEpisodes (the line-for-line twin of
 * AlertEpisode:ResolveInactiveEpisodes - keep the two suites symmetric).
 *
 * The job used to read the newest 1,000 open episodes of every project
 * every five minutes - so past 1,000 the older, quiet ones were never
 * resolved - and start every due resolve at once. It now runs
 * EpisodeInactivityResolve over incident episodes, whose own suites pin
 * the paging, the concurrency, the re-read before each resolve, the
 * deadline and the SQL (EpisodeInactivityResolve.test.ts, and
 * EpisodeInactivityResolvePostgres.test.ts on Postgres). This one pins the
 * job's wiring: its schedule, which tables its query names, where the
 * query runs, how it resolves (no user, every member incident with it,
 * saying why), that it hands the engine its deadline - and that it no
 * longer reads episodes or rules through the services one way or another.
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
jest.mock("Common/Server/Services/IncidentEpisodeService", () => {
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

jest.mock("Common/Server/Services/IncidentGroupingRuleService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
    },
  };
});

import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import IncidentGroupingRuleService from "Common/Server/Services/IncidentGroupingRuleService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "Common/Server/Utils/Episode/EpisodeMembershipLock";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import { EPISODE_RESOLVED_NO_NEW_INCIDENT } from "Common/Utils/Monitor/StatusChangeNotes";
import { INCIDENT_EPISODE_RESOLVE_INACTIVE } from "../../../../FeatureSet/Workers/Jobs/IncidentEpisode/ResolveInactiveEpisodes";
import {
  EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
  getInactiveEpisodesSql,
} from "../../../../FeatureSet/Workers/Utils/EpisodeInactivityResolve";

const JOB_NAME: string = "IncidentEpisode:ResolveInactiveEpisodes";

interface ServiceMock {
  findBy: jest.Mock;
  findOneBy: jest.Mock;
  findOneById: jest.Mock;
}

const episodeService: ServiceMock & { resolveEpisode: jest.Mock } =
  IncidentEpisodeService as unknown as ServiceMock & {
    resolveEpisode: jest.Mock;
  };
const ruleService: ServiceMock =
  IncidentGroupingRuleService as unknown as ServiceMock;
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

describe("IncidentEpisode:ResolveInactiveEpisodes", () => {
  test("runs every five minutes, one run at a time (RunCron's lock is not opted out of)", () => {
    expect(mockCapturedJobs[JOB_NAME]).toBeDefined();
    expect(mockCapturedJobs[JOB_NAME]!.options).toEqual({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
    });
  });

  test("its query names the incident tables, and runs on the episode repository", async () => {
    expect(INCIDENT_EPISODE_RESOLVE_INACTIVE.jobName).toBe(JOB_NAME);
    expect(INCIDENT_EPISODE_RESOLVE_INACTIVE.memberName).toBe("incident");
    expect(INCIDENT_EPISODE_RESOLVE_INACTIVE.tables).toEqual({
      episodeTable: "IncidentEpisode",
      episodeRuleColumn: "incidentGroupingRuleId",
      episodeLastMemberAddedColumn: "lastIncidentAddedAt",
      ruleTable: "IncidentGroupingRule",
    });

    mockEpisodeQuery.mockResolvedValue([{ episodeId: EPISODE_ID }]);

    await expect(
      INCIDENT_EPISODE_RESOLVE_INACTIVE.query("SELECT 1", [1, 2]),
    ).resolves.toEqual([{ episodeId: EPISODE_ID }]);
    expect(mockEpisodeQuery).toHaveBeenCalledWith("SELECT 1", [1, 2]);
  });

  test("resolves with no user, every incident still open in the episode with it, saying why", async () => {
    const episodeId: ObjectID = new ObjectID(EPISODE_ID);

    await INCIDENT_EPISODE_RESOLVE_INACTIVE.resolveEpisode(episodeId);

    expect(episodeService.resolveEpisode).toHaveBeenCalledTimes(1);
    expect(episodeService.resolveEpisode).toHaveBeenCalledWith(
      episodeId,
      undefined,
      true,
      EPISODE_RESOLVED_NO_NEW_INCIDENT,
    );
  });

  test("an episode is read again and resolved holding its incident episode membership lock, the one the grouping engine holds (#13294)", async () => {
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
        await INCIDENT_EPISODE_RESOLVE_INACTIVE.withEpisodeLock(
          episodeId,
          async (): Promise<string> => {
            return "done";
          },
        );

      expect(result).toBe("done");
      expect(run).toHaveBeenCalledTimes(1);
      expect(run.mock.calls[0]![0]).toMatchObject({
        kind: EpisodeMembershipLockKind.Incident,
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
        tables: INCIDENT_EPISODE_RESOLVE_INACTIVE.tables,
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
        tables: INCIDENT_EPISODE_RESOLVE_INACTIVE.tables,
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
