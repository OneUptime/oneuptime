import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import OnCallNotRunOnCreate from "../../../Server/Utils/OnCall/OnCallNotRunOnCreate";
import OnCallPoliciesExecutedEntry from "../../../Server/Utils/OnCall/OnCallPoliciesExecutedEntry";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import ObjectID from "../../../Types/ObjectID";
import { StartingStage } from "../../../Utils/StartingStage";
import InMemoryLocks from "../TestingUtils/InMemoryLocks";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW EPISODE'S ON-CALL POLICIES RUN ONCE, HOWEVER OFTEN ITS CREATE'S
 * STEPS RUN (#12531).
 *
 * An episode's create steps can run twice: its follow-up job
 * (RecordCreatedFollowUp) takes them over when the server that made it
 * stopped part-way, and runs them again when its own run fails. Before
 * anything is paged the fan-out marks the start (onCallPoliciesStartedAt,
 * written only while empty). The run that marks it pages everything; a run
 * that finds it marked pages only the policies no execution log of the
 * episode names, so nobody is paged twice and a policy the first run never
 * reached still pages. Its feed's "On-Call Policy Executed" entry names the
 * policies that paged, never one twice: written once, by a later run too
 * when the run before it stopped first (#13595).
 *
 * Before #12531 an episode had no mark: a second run paged every policy
 * again.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000201",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000202",
);
const POLICY_A: string = "12531000-0000-4000-8000-00000000020a";
const POLICY_B: string = "12531000-0000-4000-8000-00000000020b";
const OBSERVER_A: string = "12531000-0000-4000-8000-00000000020c";
const OBSERVER_B: string = "12531000-0000-4000-8000-00000000020d";
// The grouping rule that opened an episode (#13596).
const RULE_ID: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000203");

type Episode = IncidentEpisode | AlertEpisode;

type FanOut = (
  episode: unknown,
  stage: StartingStage,
  paging: OnCallRulesPaging,
) => Promise<void>;

interface EpisodeKind {
  name: string;
  service: typeof IncidentEpisodeService | typeof AlertEpisodeService;
  episode: () => Episode;
  // Its feed's entries are written by this, from its feed service.
  feed: { target: unknown; method: string };
  // The execution logs' column that names the episode.
  logColumn: string;
  // Its kind of episode membership lock (EpisodeMembershipLock).
  lockKind: EpisodeMembershipLockKind;
  // The episode, as a grouping rule opens it: naming the rule.
  openedByRule: (episode: Episode) => Episode;
}

function policies(policyIds: Array<string>): Array<OnCallDutyPolicy> {
  return policyIds.map((policyId: string): OnCallDutyPolicy => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = policyId;
    policy.name = `Policy ${policyId.slice(-1).toUpperCase()}`;
    return policy;
  });
}

const KINDS: Array<EpisodeKind> = [
  {
    name: "incident episode",
    service: IncidentEpisodeService,
    episode: (): IncidentEpisode => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode.id = EPISODE_ID;
      episode.projectId = PROJECT_ID;
      episode.onCallDutyPolicies = policies([POLICY_A, POLICY_B]);
      return episode;
    },
    feed: {
      target: IncidentEpisodeFeedService,
      method: "createIncidentEpisodeFeedItem",
    },
    logColumn: "triggeredByIncidentEpisodeId",
    lockKind: EpisodeMembershipLockKind.Incident,
    openedByRule: (episode: Episode): Episode => {
      (episode as IncidentEpisode).incidentGroupingRuleId = RULE_ID;
      return episode;
    },
  },
  {
    name: "alert episode",
    service: AlertEpisodeService,
    episode: (): AlertEpisode => {
      const episode: AlertEpisode = new AlertEpisode();
      episode.id = EPISODE_ID;
      episode.projectId = PROJECT_ID;
      episode.onCallDutyPolicies = policies([POLICY_A, POLICY_B]);
      return episode;
    },
    feed: {
      target: AlertEpisodeFeedService,
      method: "createAlertEpisodeFeedItem",
    },
    logColumn: "triggeredByAlertEpisodeId",
    lockKind: EpisodeMembershipLockKind.Alert,
    openedByRule: (episode: Episode): Episode => {
      (episode as AlertEpisode).alertGroupingRuleId = RULE_ID;
      return episode;
    },
  },
];

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
let pageObservers: SpyInstance<typeof OnCallObserverPaging.pagePolicies>;
let notRun: SpyInstance<typeof OnCallNotRunOnCreate.createFeedItem>;
let readLogs: ReturnType<typeof jest.fn>;
let feedEntries: Array<string>;

// The execution logs a run's pages leave behind, as the database holds them.
let logs: Array<OnCallDutyPolicyExecutionLog>;
// Whether the start is marked, as the episode's row holds it.
let marked: boolean;

function log(policyId: string): OnCallDutyPolicyExecutionLog {
  const row: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  row.onCallDutyPolicyId = new ObjectID(policyId);
  return row;
}

beforeEach(() => {
  logs = [];
  marked = false;
  feedEntries = [];

  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation((async (policyId: ObjectID): Promise<void> => {
      logs.push(log(policyId.toString()));
    }) as never) as unknown as typeof executePolicy;
  pageObservers = jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockImplementation((async (data: {
      policyIds: Array<string>;
    }): Promise<Array<string>> => {
      for (const policyId of data.policyIds) {
        logs.push(log(policyId));
      }
      return [];
    }) as never) as unknown as typeof pageObservers;
  notRun = jest
    .spyOn(OnCallNotRunOnCreate, "createFeedItem")
    .mockResolvedValue(undefined) as unknown as typeof notRun;
  /*
   * The episode's feed, as a run that finds the start claimed reads it: it
   * has the line once a run wrote it (hasFeedItem, #13554).
   */
  jest
    .spyOn(OnCallNotRunOnCreate, "hasFeedItem")
    .mockImplementation(async (): Promise<boolean> => {
      return notRun.mock.calls.length > 0;
    });
  // And the entry naming the policies that paged, once a run wrote it (#13595).
  jest
    .spyOn(OnCallPoliciesExecutedEntry, "hasFeedItem")
    .mockImplementation(async (): Promise<boolean> => {
      return feedEntries.some((entry: string): boolean => {
        return entry.includes("On-Call Policy Executed");
      });
    });

  readLogs = jest.fn(async (): Promise<Array<OnCallDutyPolicyExecutionLog>> => {
    return logs;
  });
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
    .mockImplementation(readLogs as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function paging(observerPolicyIds: Array<string>): OnCallRulesPaging {
  return {
    addedPolicyIds: [],
    observerPolicyIds: observerPolicyIds,
    holds: new Map<string, OnCallRulePagingHold>(),
  };
}

/*
 * The episode as the fan-out reads it back, its policies with it; the flag
 * and the feed entry it writes once it paged.
 */
function standInEpisode(kind: EpisodeKind, episode: Episode): void {
  jest.spyOn(kind.service, "findOneById").mockResolvedValue(episode as never);
  jest.spyOn(kind.service, "updateOneById").mockResolvedValue(1);
  jest
    .spyOn(
      kind.feed.target as Record<string, (data: unknown) => Promise<unknown>>,
      kind.feed.method,
    )
    .mockImplementation((async (data: {
      feedInfoInMarkdown: string;
    }): Promise<void> => {
      feedEntries.push(data.feedInfoInMarkdown);
    }) as never);
}

// The episode's mark, written only while it is empty, as the database does.
function markOnce(kind: EpisodeKind): void {
  jest
    .spyOn(kind.service, "claimOnCallPoliciesStart")
    .mockImplementation(async (): Promise<boolean> => {
      if (marked) {
        return false;
      }
      marked = true;
      return true;
    });
}

function runFanOut(
  kind: EpisodeKind,
  stage: StartingStage = StartingStage.Open,
  observers: Array<string> = [OBSERVER_A, OBSERVER_B],
  episode: Episode = kind.episode(),
): Promise<void> {
  const target: Record<string, FanOut> = kind.service as unknown as Record<
    string,
    FanOut
  >;
  return target["executeEpisodeOnCallDutyPoliciesAsync"]!.bind(kind.service)(
    episode,
    stage,
    paging(observers),
  );
}

function paged(): Array<string> {
  return executePolicy.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

describe.each(KINDS)("a new $name's on-call policies", (kind: EpisodeKind) => {
  beforeEach(() => {
    standInEpisode(kind, kind.episode());
  });

  test("the first run marks the start, then pages every policy and observer, and its feed names them", async () => {
    markOnce(kind);

    await runFanOut(kind);

    expect(marked).toBe(true);
    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    expect(pageObservers.mock.calls[0]![0].policyIds).toEqual([
      OBSERVER_A,
      OBSERVER_B,
    ]);
    // The first run reads no logs: nothing ran before it.
    expect(readLogs).not.toHaveBeenCalled();

    expect(feedEntries).toHaveLength(1);
    expect(feedEntries[0]).toContain("Policy A");
    expect(feedEntries[0]).toContain("Policy B");
  });

  test("REGRESSION: its create's steps run again - its follow-up job taking over - and nobody is paged twice", async () => {
    markOnce(kind);

    await runFanOut(kind);
    await runFanOut(kind);

    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    expect(pageObservers).toHaveBeenCalledTimes(2);
    expect(pageObservers.mock.calls[1]![0].policyIds).toEqual([]);

    // Its feed says once that they ran.
    expect(feedEntries).toHaveLength(1);

    // The logs of this episode are what is read.
    expect(
      (readLogs.mock.calls[0]![0] as { query: Record<string, unknown> }).query,
    ).toEqual({ [kind.logColumn]: EPISODE_ID });
  });

  test("REGRESSION: a run that stopped part-way: the next pages only the policies the first never reached, and its feed - which the first never wrote to - names every policy that paged, once (#13595)", async () => {
    markOnce(kind);

    // The first run marked the start and paged A, then its server stopped.
    marked = true;
    logs.push(log(POLICY_A), log(OBSERVER_A));

    await runFanOut(kind);

    expect(paged()).toEqual([POLICY_B]);
    expect(pageObservers.mock.calls[0]![0].policyIds).toEqual([OBSERVER_B]);

    expect(feedEntries).toHaveLength(1);
    expect(feedEntries[0]).toContain("Policy A");
    expect(feedEntries[0]).toContain("Policy B");
  });

  test("a run that stopped part-way once the entry was in: the next pages only the policies the first never reached, and names only those", async () => {
    markOnce(kind);

    // The first run paged A and said so, then its server stopped.
    marked = true;
    logs.push(log(POLICY_A), log(OBSERVER_A));
    feedEntries.push("#### On-Call Policy Executed\n\n- Policy A\n");

    await runFanOut(kind);

    expect(paged()).toEqual([POLICY_B]);
    expect(feedEntries).toHaveLength(2);
    expect(feedEntries[1]).toContain("Policy B");
    expect(feedEntries[1]).not.toContain("Policy A");
  });

  test("the mark is claimed before anything is paged", async () => {
    const order: Array<string> = [];
    jest
      .spyOn(kind.service, "claimOnCallPoliciesStart")
      .mockImplementation(async (): Promise<boolean> => {
        order.push("claimed");
        return true;
      });
    executePolicy.mockImplementation((async (): Promise<void> => {
      order.push("paged");
    }) as never);

    await runFanOut(kind);

    expect(order).toEqual(["claimed", "paged", "paged"]);
    expect(
      jest.mocked(kind.service.claimOnCallPoliciesStart).mock.calls[0]![0],
    ).toEqual(EPISODE_ID);
  });

  test("a mark that cannot be written never skips a page", async () => {
    jest
      .spyOn(kind.service, "claimOnCallPoliciesStart")
      .mockRejectedValue(new Error("The database is gone"));

    await runFanOut(kind);

    expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
  });

  test("a later run that cannot read what ran pages nobody, and throws, so the job runs it again", async () => {
    markOnce(kind);
    marked = true;
    readLogs.mockRejectedValue(new Error("The database is gone"));

    await expect(runFanOut(kind)).rejects.toThrow("The database is gone");

    expect(executePolicy).not.toHaveBeenCalled();
    expect(pageObservers).not.toHaveBeenCalled();
    expect(feedEntries).toEqual([]);
  });

  test("created already acknowledged: its feed says once that nobody was paged, however often its steps run", async () => {
    markOnce(kind);

    await runFanOut(kind, StartingStage.Acknowledged);
    await runFanOut(kind, StartingStage.Acknowledged);

    expect(executePolicy).not.toHaveBeenCalled();
    expect(pageObservers).not.toHaveBeenCalled();
    expect(notRun).toHaveBeenCalledTimes(1);
  });

  test("no policies at all: nothing is marked, read or paged", async () => {
    const claim: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return true;
    });
    jest
      .spyOn(kind.service, "claimOnCallPoliciesStart")
      .mockImplementation(claim as never);

    const episode: Episode = kind.episode();
    episode.onCallDutyPolicies = [];
    standInEpisode(kind, episode);

    await runFanOut(kind, StartingStage.Open, [], episode);

    expect(claim).not.toHaveBeenCalled();
    expect(readLogs).not.toHaveBeenCalled();
    expect(executePolicy).not.toHaveBeenCalled();
  });
});

/*
 * AN EPISODE ITS GROUPING RULE TOOK OUT AGAIN PAGES NOBODY (#13596).
 *
 * A grouping rule opens an episode, then puts the records it opens it with
 * in it, holding the episode's membership lock (EpisodeMembershipLock) from
 * before the episode exists. Should none of them join it - each put in
 * another episode meanwhile, in a project that allows a record in only one
 * - the rule takes the episode out again before it gives the lock back.
 * The episode's create's chain pages its on-call policies beside the rule:
 * so the fan-out reads an episode a rule opened under that lock, once the
 * rule is done with it, and one that is gone pages nobody - nor the
 * observers its on-call rules page - and writes nothing. One created by
 * hand has no rule filling it, and is read at once.
 */
describe.each(KINDS)(
  "a new $name its grouping rule took out again (#13596)",
  (kind: EpisodeKind) => {
    beforeEach(() => {
      new InMemoryLocks().install();
    });

    test("one gone by the time its paging reads it pages nobody, nor its on-call rules' observers, and writes nothing", async () => {
      const claim: ReturnType<typeof jest.fn> = jest.fn(async () => {
        return true;
      });
      jest
        .spyOn(kind.service, "claimOnCallPoliciesStart")
        .mockImplementation(claim as never);

      standInEpisode(kind, kind.episode());
      jest.spyOn(kind.service, "findOneById").mockResolvedValue(null);

      await runFanOut(
        kind,
        StartingStage.Open,
        [OBSERVER_A, OBSERVER_B],
        kind.openedByRule(kind.episode()),
      );

      expect(claim).not.toHaveBeenCalled();
      expect(executePolicy).not.toHaveBeenCalled();
      expect(pageObservers).not.toHaveBeenCalled();
      expect(notRun).not.toHaveBeenCalled();
      expect(feedEntries).toEqual([]);
    });

    test("one created by hand is read at once: no rule fills it, so its membership lock is not taken", async () => {
      markOnce(kind);
      standInEpisode(kind, kind.episode());

      jest.spyOn(EpisodeMembershipLock, "run");

      await runFanOut(kind);

      expect(EpisodeMembershipLock.run).not.toHaveBeenCalled();
      expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    });

    test("its paging reads it only once its membership lock is given back: the rule that opened it is done with it", async () => {
      markOnce(kind);
      standInEpisode(kind, kind.episode());

      let ruleIsDone: () => void = (): void => {};
      const ruleWorks: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          ruleIsDone = resolve;
        },
      );

      // The rule holds the episode's lock, putting its first records in it.
      const rule: Promise<void> = EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: EPISODE_ID,
        work: (): Promise<void> => {
          return ruleWorks;
        },
      });

      const fanOut: Promise<void> = runFanOut(
        kind,
        StartingStage.Open,
        [OBSERVER_A, OBSERVER_B],
        kind.openedByRule(kind.episode()),
      );

      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 20);
      });

      // It waits for the rule: nothing read, nothing paged.
      expect(kind.service.findOneById).not.toHaveBeenCalled();
      expect(executePolicy).not.toHaveBeenCalled();

      ruleIsDone();
      await rule;
      await fanOut;

      expect(paged().sort()).toEqual([POLICY_A, POLICY_B].sort());
    });
  },
);
