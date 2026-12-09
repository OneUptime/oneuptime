import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentGroupingRule from "Common/Models/DatabaseModels/IncidentGroupingRule";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import {
  EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
  EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
} from "Common/Utils/Monitor/StatusChangeNotes";

/*
 * IncidentEpisode:AutoResolve (the line-for-line twin of
 * AlertEpisode:AutoResolve - keep the two suites symmetric).
 *
 * The job used to read the same first 1,000 open episodes every minute and
 * start two queries for each at once, so past 1,000 the rest never
 * resolved. It now runs EpisodeAutoResolve over incident episodes, whose own
 * suite pins the paging, the batching, the concurrency, the deadline and
 * the decision. This one pins the job's wiring: which episodes it reads
 * (open ones, a keyset page at a time), which tables its aggregate query
 * names, how it reads rules and states, and how it writes - and that it no
 * longer reads members or incidents episode by episode.
 */

/*
 * The part of typeorm's FindOperator these assertions read. typeorm is
 * Common's dependency, not App's, so its type cannot be imported here
 * (TestImportsResolveFromApp.test.ts): the structural type says exactly as
 * much as the assertions rely on.
 */
interface ReadFindOperator {
  getSql?: ((aliasPath: string) => string) | undefined;
  objectLiteralParameters?: Record<string, unknown> | undefined;
}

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

const mockMemberQuery: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/IncidentEpisodeService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      updateOneById: jest.fn(),
      resolveEpisode: jest.fn(),
      acknowledgeEpisode: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentEpisodeMemberService", () => {
  return {
    __esModule: true,
    default: {
      // Mocked only to prove the per-episode read is gone.
      getIncidentsInEpisode: jest.fn(),
      getRepository: jest.fn(() => {
        return { manager: { query: mockMemberQuery } };
      }),
    },
  };
});

jest.mock("Common/Server/Services/IncidentStateService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/IncidentGroupingRuleService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/IncidentService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import IncidentEpisodeMemberService from "Common/Server/Services/IncidentEpisodeMemberService";
import IncidentGroupingRuleService from "Common/Server/Services/IncidentGroupingRuleService";
import IncidentService from "Common/Server/Services/IncidentService";
import IncidentStateService from "Common/Server/Services/IncidentStateService";
import logger from "Common/Server/Utils/Logger";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "Common/Server/Utils/Episode/EpisodeMembershipLock";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { INCIDENT_EPISODE_AUTO_RESOLVE } from "../../../../FeatureSet/Workers/Jobs/IncidentEpisode/AutoResolve";
import {
  AutoResolveEpisode,
  AutoResolveRule,
  AutoResolveState,
  EPISODE_AUTO_RESOLVE_PAGE_SIZE,
  getEpisodeMemberCountsSql,
} from "../../../../FeatureSet/Workers/Utils/EpisodeAutoResolve";

const JOB_NAME: string = "IncidentEpisode:AutoResolve";

const episodeService: {
  findBy: jest.Mock;
  updateOneById: jest.Mock;
  resolveEpisode: jest.Mock;
  acknowledgeEpisode: jest.Mock;
} = IncidentEpisodeService as unknown as {
  findBy: jest.Mock;
  updateOneById: jest.Mock;
  resolveEpisode: jest.Mock;
  acknowledgeEpisode: jest.Mock;
};
const memberService: { getIncidentsInEpisode: jest.Mock } =
  IncidentEpisodeMemberService as unknown as {
    getIncidentsInEpisode: jest.Mock;
  };
const stateService: { findBy: jest.Mock } = IncidentStateService as unknown as {
  findBy: jest.Mock;
};
const ruleService: { findBy: jest.Mock } =
  IncidentGroupingRuleService as unknown as { findBy: jest.Mock };
const recordService: { findBy: jest.Mock } = IncidentService as unknown as {
  findBy: jest.Mock;
};

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-0000-4000-8000-000000000001",
);
const RULE_ID: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-000000000001");
const EPISODE_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-000000000001",
);

function cursorOf(query: Record<string, unknown>): string | undefined {
  const cursor: ReadFindOperator | undefined = query["_id"] as
    | ReadFindOperator
    | undefined;

  if (!cursor) {
    return undefined;
  }

  expect(cursor.getSql!("_id")).toMatch(/_id > :/);
  return String(Object.values(cursor.objectLiteralParameters!)[0]);
}

beforeEach(() => {
  jest.clearAllMocks();
  episodeService.findBy.mockResolvedValue([]);
  stateService.findBy.mockResolvedValue([]);
  ruleService.findBy.mockResolvedValue([]);
  mockMemberQuery.mockResolvedValue([]);
});

describe("IncidentEpisode:AutoResolve", () => {
  test("runs every minute, one run at a time (RunCron's lock is not opted out of)", () => {
    expect(mockCapturedJobs[JOB_NAME]).toBeDefined();
    expect(mockCapturedJobs[JOB_NAME]!.options).toEqual({
      schedule: EVERY_MINUTE,
      runOnStartup: false,
    });
    expect(mockCapturedJobs[JOB_NAME]!.options["allowOverlap"]).toBeUndefined();
  });

  test("reads open episodes a keyset page at a time, in _id order", async () => {
    const afterId: ObjectID = new ObjectID(
      "cccccccc-0000-4000-8000-000000000099",
    );

    await INCIDENT_EPISODE_AUTO_RESOLVE.readOpenEpisodes({
      afterId: null,
      limit: EPISODE_AUTO_RESOLVE_PAGE_SIZE,
    });
    await INCIDENT_EPISODE_AUTO_RESOLVE.readOpenEpisodes({
      afterId,
      limit: EPISODE_AUTO_RESOLVE_PAGE_SIZE,
    });

    const [first, second] = episodeService.findBy.mock.calls.map(
      (call: Array<unknown>) => {
        return call[0] as {
          query: Record<string, unknown>;
          select: Record<string, unknown>;
          sort: Record<string, unknown>;
          limit: number;
          skip: number;
        };
      },
    );

    for (const read of [first!, second!]) {
      expect(
        (read.query["resolvedAt"] as ReadFindOperator).getSql!("r"),
      ).toMatch(/r IS NULL/);
      expect(read.sort).toEqual({ _id: SortOrder.Ascending });
      expect(read.limit).toBe(EPISODE_AUTO_RESOLVE_PAGE_SIZE);
      expect(read.skip).toBe(0);
      expect(Object.keys(read.select).sort()).toEqual([
        "_id",
        "allIncidentsResolvedAt",
        "currentIncidentStateId",
        "incidentGroupingRuleId",
        "projectId",
      ]);
    }

    expect(cursorOf(first!.query)).toBeUndefined();
    expect(cursorOf(second!.query)).toBe(afterId.toString());
  });

  test("hands the engine each episode's project, rule and stamp", async () => {
    const episode: IncidentEpisode = new IncidentEpisode(EPISODE_ID);
    episode.projectId = PROJECT_ID;
    episode.incidentGroupingRuleId = RULE_ID;
    episode.allIncidentsResolvedAt = new Date("2026-11-14T09:00:00.000Z");
    episodeService.findBy.mockResolvedValue([episode]);

    const episodes: Array<AutoResolveEpisode> =
      await INCIDENT_EPISODE_AUTO_RESOLVE.readOpenEpisodes({
        afterId: null,
        limit: 10,
      });

    expect(episodes).toEqual([
      {
        id: EPISODE_ID,
        projectId: PROJECT_ID,
        groupingRuleId: RULE_ID,
        allMembersResolvedAt: new Date("2026-11-14T09:00:00.000Z"),
        currentStateId: null,
      },
    ]);
  });

  test("reads the page's grouping rules and states in one query each", async () => {
    const rule: IncidentGroupingRule = new IncidentGroupingRule(RULE_ID);
    rule.enableResolveDelay = true;
    rule.resolveDelayMinutes = 15;
    ruleService.findBy.mockResolvedValue([rule]);

    const rules: Map<string, AutoResolveRule> =
      await INCIDENT_EPISODE_AUTO_RESOLVE.readRules([RULE_ID]);
    expect(rules.get(RULE_ID.toString())).toEqual({
      enableResolveDelay: true,
      resolveDelayMinutes: 15,
    });
    expect(ruleService.findBy).toHaveBeenCalledTimes(1);

    const state: IncidentState = new IncidentState();
    state.projectId = PROJECT_ID;
    state.order = 3;
    state.isResolvedState = true;
    stateService.findBy.mockResolvedValue([state]);

    const states: Array<AutoResolveState> =
      await INCIDENT_EPISODE_AUTO_RESOLVE.readStates([PROJECT_ID]);
    expect(states).toEqual([state]);
    expect(
      Object.keys(
        (
          stateService.findBy.mock.calls[0]![0] as {
            select: Record<string, unknown>;
          }
        ).select,
      ).sort(),
    ).toEqual([
      "_id",
      "isAcknowledgedState",
      "isResolvedState",
      "order",
      "projectId",
    ]);
  });

  test("counts members with one aggregate query over the incident tables", async () => {
    expect(INCIDENT_EPISODE_AUTO_RESOLVE.tables).toEqual({
      memberTable: "IncidentEpisodeMember",
      memberEpisodeColumn: "incidentEpisodeId",
      memberRecordColumn: "incidentId",
      recordTable: "Incident",
      recordStateColumn: "currentIncidentStateId",
      stateTable: "IncidentState",
    });

    const sql: string = getEpisodeMemberCountsSql(
      INCIDENT_EPISODE_AUTO_RESOLVE.tables,
    );
    await INCIDENT_EPISODE_AUTO_RESOLVE.query(sql, [
      [EPISODE_ID.toString()],
      [3],
    ]);

    expect(mockMemberQuery).toHaveBeenCalledWith(sql, [
      [EPISODE_ID.toString()],
      [3],
    ]);
  });

  test("writes the stamp, and resolves without cascading to the incidents", async () => {
    const at: Date = new Date("2026-11-14T10:00:00.000Z");

    await INCIDENT_EPISODE_AUTO_RESOLVE.setAllMembersResolvedAt({
      episodeId: EPISODE_ID,
      at,
    });
    await INCIDENT_EPISODE_AUTO_RESOLVE.setAllMembersResolvedAt({
      episodeId: EPISODE_ID,
      at: null,
    });
    await INCIDENT_EPISODE_AUTO_RESOLVE.resolveEpisode(EPISODE_ID);
    await INCIDENT_EPISODE_AUTO_RESOLVE.acknowledgeEpisode!(EPISODE_ID);

    expect(episodeService.updateOneById.mock.calls).toEqual([
      [
        {
          id: EPISODE_ID,
          data: { allIncidentsResolvedAt: at },
          props: { isRoot: true },
        },
      ],
      [
        {
          id: EPISODE_ID,
          data: { allIncidentsResolvedAt: null },
          props: { isRoot: true },
        },
      ],
    ]);
    /*
     * As OneUptime, and saying why on the episode's State Timeline: never
     * "Resolved via API." (#9959).
     */
    expect(episodeService.resolveEpisode).toHaveBeenCalledWith(
      EPISODE_ID,
      undefined,
      false,
      EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
    );
    expect(episodeService.acknowledgeEpisode).toHaveBeenCalledWith(
      EPISODE_ID,
      undefined,
      false,
      EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
    );
  });

  test("a run resolves an episode whose incidents are all resolved, with no read per episode or per incident", async () => {
    const episode: IncidentEpisode = new IncidentEpisode(EPISODE_ID);
    episode.projectId = PROJECT_ID;
    episodeService.findBy.mockResolvedValue([episode]);

    const resolved: IncidentState = new IncidentState();
    resolved.projectId = PROJECT_ID;
    resolved.order = 3;
    resolved.isResolvedState = true;
    stateService.findBy.mockResolvedValue([resolved]);

    mockMemberQuery.mockResolvedValue([
      { episodeId: EPISODE_ID.toString(), memberCount: 4, unresolvedCount: 0 },
    ]);

    await mockCapturedJobs[JOB_NAME]!.run();

    expect(episodeService.resolveEpisode).toHaveBeenCalledWith(
      EPISODE_ID,
      undefined,
      false,
      EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
    );
    expect(episodeService.acknowledgeEpisode).not.toHaveBeenCalled();
    /*
     * The page's count, then the episode's own, again, holding its
     * membership lock just before its resolve (#13294).
     */
    expect(mockMemberQuery).toHaveBeenCalledTimes(2);
    expect(mockMemberQuery.mock.calls[1]![1]).toEqual([
      [EPISODE_ID.toString()],
      [3],
      [0],
    ]);
    // THE regressions removed: a member read and an incident read per episode.
    expect(memberService.getIncidentsInEpisode).not.toHaveBeenCalled();
    expect(recordService.findBy).not.toHaveBeenCalled();
  });

  test("an episode is resolved holding its incident episode membership lock, the one the grouping engine holds (#13294)", async () => {
    const run: jest.SpyInstance = jest
      .spyOn(EpisodeMembershipLock, "run")
      .mockImplementation((async (data: {
        work: () => Promise<unknown>;
      }): Promise<unknown> => {
        expect(episodeService.resolveEpisode).not.toHaveBeenCalled();
        const result: unknown = await data.work();
        expect(episodeService.resolveEpisode).toHaveBeenCalledTimes(1);
        return result;
      }) as never);

    try {
      const result: string =
        await INCIDENT_EPISODE_AUTO_RESOLVE.withEpisodeLock(
          EPISODE_ID,
          async (): Promise<string> => {
            await INCIDENT_EPISODE_AUTO_RESOLVE.resolveEpisode(EPISODE_ID);
            await INCIDENT_EPISODE_AUTO_RESOLVE.acknowledgeEpisode!(EPISODE_ID);
            return "resolved";
          },
        );

      expect(result).toBe("resolved");
      expect(run).toHaveBeenCalledTimes(1);
      expect(run.mock.calls[0]![0]).toMatchObject({
        kind: EpisodeMembershipLockKind.Incident,
        episodeId: EPISODE_ID,
      });
    } finally {
      run.mockRestore();
    }
  });

  test("a run that fails is logged, and fails the job: the next minute tries again", async () => {
    episodeService.findBy.mockRejectedValue(new Error("connection reset"));

    await expect(mockCapturedJobs[JOB_NAME]!.run()).rejects.toThrow(
      "connection reset",
    );
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("connection reset"),
    );
  });
});
