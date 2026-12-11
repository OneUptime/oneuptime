import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import RecordCreatedFollowUp from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { StartingStage } from "../../../Utils/StartingStage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW EPISODE'S "ON-CALL POLICY EXECUTED" ENTRY IS WRITTEN ONCE, HOWEVER
 * ITS RUNS STOP OR FAIL (#13595).
 *
 * An incident or alert episode created open pages its on-call policies, and
 * its feed says which in one entry: "On-Call Policy Executed", naming them.
 * Its on-call fan-out claims the start of those policies first
 * (OnCallPoliciesStart, #12531), pages them, then writes the entry. It wrote
 * the entry only for the policies that run paged - those no earlier start
 * had run - and dropped a write that failed, logged. So a run that stopped
 * after its pages and before the entry - a deploy, a crash - left the feed
 * without it for good: the next run found every policy run, paged nobody,
 * which is right, and wrote nothing, which is not. A write that failed
 * counted as done. As #13554 did for "No one was paged": a run that finds
 * the start claimed writes the entry unless the feed has it, naming every
 * policy that paged - their execution logs say which - and a write that
 * fails fails the step, which the job runs again.
 *
 * Each episode's own fan-out runs as its follow-up job's paging step runs
 * it when it takes over the episode's steps (takeOverCreated): one step,
 * not caught, run again from where it failed, up to the job's attempts.
 * What the database holds - the claim of the start, the execution logs the
 * pages leave behind, the episode's feed - is stood in, read as the database
 * reads it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13595000-0000-4000-8000-000000000001",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "13595000-0000-4000-8000-000000000002",
);
const PRIMARY: string = "13595000-0000-4000-8000-00000000000a";
const DATABASE: string = "13595000-0000-4000-8000-00000000000b";
const OBSERVERS: string = "13595000-0000-4000-8000-00000000000c";

const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

// The `%...%` around what a case-insensitive LIKE looks for.
const LIKE_WILDCARDS: RegExp = /^%|%$/g;

type AnyFunction = (...args: Array<unknown>) => Promise<unknown>;

type FanOut = (
  episode: unknown,
  stage: StartingStage,
  paging: OnCallRulesPaging,
) => Promise<void>;

type Episode = IncidentEpisode | AlertEpisode;

interface EpisodeKind {
  name: string;
  service: unknown;
  episode: () => Episode;
  feedService: unknown;
  // Its feed's columns: the one that names the episode, and its event type.
  recordKey: string;
  eventTypeKey: string;
  onCallEventType: string;
  // The execution logs' column that names the episode.
  logColumn: string;
}

function withItsPolicies<T extends Episode>(episode: T): T {
  episode.id = EPISODE_ID;
  episode.projectId = PROJECT_ID;
  episode.onCallDutyPolicies = [
    policy(PRIMARY, "Primary"),
    policy(DATABASE, "Database"),
  ];
  return episode;
}

function policy(id: string, name: string): OnCallDutyPolicy {
  const onCallDutyPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
  onCallDutyPolicy._id = id;
  onCallDutyPolicy.name = name;
  return onCallDutyPolicy;
}

const KINDS: Array<EpisodeKind> = [
  {
    name: "incident episode",
    service: IncidentEpisodeService,
    episode: (): Episode => {
      return withItsPolicies(new IncidentEpisode());
    },
    feedService: IncidentEpisodeFeedService,
    recordKey: "incidentEpisodeId",
    eventTypeKey: "incidentEpisodeFeedEventType",
    onCallEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
    logColumn: "triggeredByIncidentEpisodeId",
  },
  {
    name: "alert episode",
    service: AlertEpisodeService,
    episode: (): Episode => {
      return withItsPolicies(new AlertEpisode());
    },
    feedService: AlertEpisodeFeedService,
    recordKey: "alertEpisodeId",
    eventTypeKey: "alertEpisodeFeedEventType",
    onCallEventType: AlertEpisodeFeedEventType.OnCallPolicy,
    logColumn: "triggeredByAlertEpisodeId",
  },
];

// A row of an episode's feed, as the database holds it.
interface FeedRow {
  recordId: string;
  projectId: string;
  eventType: string;
  text: string;
}

// Whether the start of its on-call policies is claimed, as its row holds it.
let marked: boolean = false;
// The policies an execution log of the episode names, as the database holds them.
let logs: Array<string> = [];
// Its feed, as the database holds it.
let feedRows: Array<FeedRow> = [];
// How many of the next writes to its feed fail, and of the next reads.
let writesToFail: number = 0;
let readsToFail: number = 0;
// How often its feed was read.
let feedReads: number = 0;
// Its isOnCallPolicyExecuted flag: the writes that went in, and how many of the next fail.
let flagWrites: number = 0;
let flagWritesToFail: number = 0;
// Every step of a run, in order: what was paged, and what was written.
let order: Array<string> = [];

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
let pageObservers: SpyInstance<typeof OnCallObserverPaging.pagePolicies>;

function asStubbed(target: unknown): Record<string, AnyFunction> {
  return target as Record<string, AnyFunction>;
}

/*
 * The feed read as the database reads it: the episode's own entries of the
 * kind asked for, in its project, whose text has what the query looks for
 * (the `%...%` of its case-insensitive LIKE). A read that looks for no text
 * finds nothing here: it could not tell the entry from any other on-call
 * entry.
 */
function feedRowsAsRead(
  kind: EpisodeKind,
  query: Record<string, unknown>,
): Array<FeedRow> {
  const textFilter: { objectLiteralParameters?: JSONObject } | undefined =
    query["feedInfoInMarkdown"] as
      | { objectLiteralParameters?: JSONObject }
      | undefined;
  const lookedFor: Array<string> = Object.values(
    textFilter?.objectLiteralParameters || {},
  ).map((pattern: unknown): string => {
    return String(pattern).replace(LIKE_WILDCARDS, "");
  });

  return feedRows.filter((row: FeedRow): boolean => {
    return (
      row.recordId === String(query[kind.recordKey]) &&
      row.projectId === String(query["projectId"]) &&
      row.eventType === query[kind.eventTypeKey] &&
      lookedFor.length > 0 &&
      lookedFor.every((text: string): boolean => {
        return row.text.toLowerCase().includes(text);
      })
    );
  });
}

/*
 * What the episode's fan-out reads and writes, as the database answers: the
 * start of its policies claimed only while unclaimed, the execution logs
 * each page leaves behind, its policies read back, its flag, and its feed -
 * written and read as above, the next writes or reads failing when a test
 * says so. Nobody is paged: the pages are watched, not sent.
 */
function standInDatabase(kind: EpisodeKind): void {
  marked = false;
  logs = [];
  feedRows = [];
  writesToFail = 0;
  readsToFail = 0;
  feedReads = 0;
  flagWrites = 0;
  flagWritesToFail = 0;
  order = [];

  jest
    .spyOn(asStubbed(kind.service), "claimOnCallPoliciesStart")
    .mockImplementation(async (): Promise<boolean> => {
      if (marked) {
        return false;
      }

      marked = true;
      return true;
    });
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
    .mockImplementation((async (read: {
      query: Record<string, unknown>;
    }): Promise<Array<OnCallDutyPolicyExecutionLog>> => {
      expect(String(read.query[kind.logColumn])).toBe(EPISODE_ID.toString());

      return logs.map((policyId: string): OnCallDutyPolicyExecutionLog => {
        const log: OnCallDutyPolicyExecutionLog =
          new OnCallDutyPolicyExecutionLog();
        log.onCallDutyPolicyId = new ObjectID(policyId);
        return log;
      });
    }) as never);
  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation((async (policyId: ObjectID): Promise<void> => {
      order.push(`paged ${policyId.toString()}`);
      logs.push(policyId.toString());
    }) as never) as unknown as typeof executePolicy;
  pageObservers = jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockImplementation((async (data: {
      policyIds: Array<string>;
    }): Promise<Array<string>> => {
      for (const policyId of data.policyIds) {
        order.push(`paged ${policyId} as observers`);
        logs.push(policyId);
      }
      return [];
    }) as never) as unknown as typeof pageObservers;
  jest
    .spyOn(asStubbed(kind.service), "findOneById")
    .mockImplementation(async (): Promise<unknown> => {
      return kind.episode();
    });
  jest
    .spyOn(asStubbed(kind.service), "updateOneById")
    .mockImplementation((async (updateBy: {
      data: Record<string, unknown>;
    }): Promise<number> => {
      expect(updateBy.data).toEqual({ isOnCallPolicyExecuted: true });

      if (flagWritesToFail > 0) {
        flagWritesToFail--;
        throw new Error("The worker stopped");
      }

      flagWrites++;
      return 1;
    }) as never);

  jest
    .spyOn(asStubbed(kind.feedService), "create")
    .mockImplementation((async (createBy: {
      data: unknown;
    }): Promise<unknown> => {
      if (writesToFail > 0) {
        writesToFail--;
        throw new Error("The database is gone");
      }

      const data: Record<string, unknown> = createBy.data as Record<
        string,
        unknown
      >;

      order.push("entry written");
      feedRows.push({
        recordId: String(data[kind.recordKey]),
        projectId: String(data["projectId"]),
        eventType: String(data[kind.eventTypeKey]),
        text: String(data["feedInfoInMarkdown"]),
      });

      return createBy.data;
    }) as never);
  jest
    .spyOn(asStubbed(kind.feedService), "findOneBy")
    .mockImplementation((async (read: {
      query: Record<string, unknown>;
    }): Promise<FeedRow | null> => {
      feedReads++;

      if (readsToFail > 0) {
        readsToFail--;
        throw new Error("The database is gone");
      }

      return feedRowsAsRead(kind, read.query)[0] || null;
    }) as never);
}

afterEach(() => {
  jest.restoreAllMocks();
});

function paging(
  data: {
    holds?: Map<string, OnCallRulePagingHold>;
    observerPolicyIds?: Array<string>;
  } = {},
): OnCallRulesPaging {
  return {
    addedPolicyIds: [],
    observerPolicyIds: data.observerPolicyIds || [],
    holds: data.holds || new Map<string, OnCallRulePagingHold>(),
  };
}

/*
 * The episode's follow-up job taking over its steps, run again from the
 * progress it saved whenever a run throws, as the queue runs it, up to its
 * attempts. Its paging step runs the episode's fan-out, uncaught, as
 * takeOverCreated runs it. How many runs it took.
 */
async function runJobUntilItSucceeds(
  kind: EpisodeKind,
  rulesPaging: OnCallRulesPaging = paging(),
): Promise<number> {
  const fanOut: FanOut = (
    asStubbed(kind.service)[
      "executeEpisodeOnCallDutyPoliciesAsync"
    ] as unknown as FanOut
  ).bind(kind.service);

  // How far it got, as the queue keeps it between runs.
  const job: { progress?: CreatedFollowUpProgress } = {};
  const save: (progress: CreatedFollowUpProgress) => Promise<void> = async (
    progress: CreatedFollowUpProgress,
  ): Promise<void> => {
    job.progress = progress;
  };

  for (let run: number = 1; run <= RecordCreatedFollowUp.JOB_ATTEMPTS; run++) {
    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      progress: job.progress,
      save: save,
    });

    try {
      await steps.run("paging", (): Promise<void> => {
        return fanOut(kind.episode(), StartingStage.Open, rulesPaging);
      });

      return run;
    } catch {
      // The queue runs it again, from the first step not done.
    }
  }

  throw new Error("The job never got to the end of its steps");
}

// The entries that say which of its policies were executed.
function executedEntries(): Array<FeedRow> {
  return feedRows.filter((row: FeedRow): boolean => {
    return row.text.includes("On-Call Policy Executed");
  });
}

// The entry, as it names `lines` - "Primary", or "Database: not paging yet. ...".
function entryNaming(lines: Array<string>): string {
  return `#### On-Call Policy Executed\n\nThe following on-call ${
    lines.length === 1 ? "policy has" : "policies have"
  } been executed for this episode:\n\n${lines
    .map((line: string): string => {
      return `- ${line}\n`;
    })
    .join("")}`;
}

// Each of its policies paged once, over every run.
function expectEachPagedOnce(): void {
  expect(
    executePolicy.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .sort(),
  ).toEqual([PRIMARY, DATABASE].sort());
}

describe.each(KINDS)(
  "a new $name: its feed names the on-call policies that paged, once (#13595)",
  (kind: EpisodeKind) => {
    beforeEach(() => {
      standInDatabase(kind);
    });

    // Its feed's one entry naming the policies, as the database holds it.
    function expectNamedOnce(lines: Array<string>): void {
      expect(executedEntries()).toEqual([
        {
          recordId: EPISODE_ID.toString(),
          projectId: PROJECT_ID.toString(),
          eventType: kind.onCallEventType,
          text: entryNaming(lines),
        },
      ]);
    }

    test("its first run pages each of its policies and names them in one entry, without looking for it first", async () => {
      expect(await runJobUntilItSucceeds(kind)).toBe(1);

      expectEachPagedOnce();
      expectNamedOnce(["Primary", "Database"]);
      expect(feedReads).toBe(0);
      expect(flagWrites).toBe(1);
    });

    test("REGRESSION: its first write of the entry fails: the paging step fails with it, and the job's next run writes it - nobody is paged twice", async () => {
      writesToFail = 1;

      expect(await runJobUntilItSucceeds(kind)).toBe(2);

      expectEachPagedOnce();
      expectNamedOnce(["Primary", "Database"]);
    });

    test("REGRESSION: a run that stopped after its pages, before the entry: the next run writes it, naming every policy that paged, and sets the flag - nobody is paged twice", async () => {
      // The run stops right after its pages: its next write never goes in.
      flagWritesToFail = 1;

      expect(await runJobUntilItSucceeds(kind)).toBe(2);

      expect(marked).toBe(true);
      expectEachPagedOnce();
      expectNamedOnce(["Primary", "Database"]);
      expect(flagWrites).toBe(1);
    });

    test("REGRESSION: taken over from the server that made it, which paged every policy and stopped before the entry: the job writes it, naming each, and pages nobody again", async () => {
      // The server that made it claimed the start, paged both, then stopped.
      marked = true;
      logs = [PRIMARY, DATABASE];

      expect(await runJobUntilItSucceeds(kind)).toBe(1);

      expect(executePolicy).not.toHaveBeenCalled();
      expectNamedOnce(["Primary", "Database"]);
      expect(flagWrites).toBe(1);
    });

    test("REGRESSION: a run that stopped part-way through its pages: the next pages only the policy the first never reached, and its entry names both", async () => {
      // The first run claimed the start and paged Primary, then stopped.
      marked = true;
      logs = [PRIMARY];

      expect(await runJobUntilItSucceeds(kind)).toBe(1);

      expect(
        executePolicy.mock.calls.map((call: Array<unknown>): string => {
          return String(call[0]);
        }),
      ).toEqual([DATABASE]);
      expectNamedOnce(["Primary", "Database"]);
    });

    test("REGRESSION: a read of its feed that fails fails the step: the job's next run reads it again, and writes the entry", async () => {
      marked = true;
      logs = [PRIMARY, DATABASE];
      readsToFail = 1;

      expect(await runJobUntilItSucceeds(kind)).toBe(2);

      expect(feedReads).toBe(2);
      expect(executePolicy).not.toHaveBeenCalled();
      expectNamedOnce(["Primary", "Database"]);
    });

    test("REGRESSION: a policy held until working hours: the entry a later run writes still says it is not paging yet", async () => {
      marked = true;
      logs = [PRIMARY, DATABASE];

      expect(
        await runJobUntilItSucceeds(
          kind,
          paging({ holds: new Map([[DATABASE, HOLD]]) }),
        ),
      ).toBe(1);

      expectNamedOnce([
        "Primary",
        `Database: not paging yet. ${HOLD.waitingStatusMessage}`,
      ]);
    });

    test("its steps run again once the entry is in - a take-over after a server that wrote it: its feed still names them once, and nobody is paged twice", async () => {
      // Every step, as where it was made, the entry written.
      expect(await runJobUntilItSucceeds(kind)).toBe(1);
      // Then every step again, its job knowing none of them done.
      expect(await runJobUntilItSucceeds(kind)).toBe(1);

      expect(feedReads).toBe(1);
      expectEachPagedOnce();
      expectNamedOnce(["Primary", "Database"]);
      expect(flagWrites).toBe(1);
    });

    test("once the entry is in, a later run that pages a policy the earlier never reached names only that one, as a later run always did", async () => {
      // An earlier run paged Primary and named it; Database never started.
      marked = true;
      logs = [PRIMARY];
      feedRows.push({
        recordId: EPISODE_ID.toString(),
        projectId: PROJECT_ID.toString(),
        eventType: kind.onCallEventType,
        text: entryNaming(["Primary"]),
      });

      expect(await runJobUntilItSucceeds(kind)).toBe(1);

      expect(
        executePolicy.mock.calls.map((call: Array<unknown>): string => {
          return String(call[0]);
        }),
      ).toEqual([DATABASE]);
      expect(
        executedEntries().map((row: FeedRow): string => {
          return row.text;
        }),
      ).toEqual([entryNaming(["Primary"]), entryNaming(["Database"])]);
    });

    test("every page goes out before the entry: one that cannot be written holds back no observer's page, and none is paged twice", async () => {
      writesToFail = 1;

      expect(
        await runJobUntilItSucceeds(
          kind,
          paging({ observerPolicyIds: [OBSERVERS] }),
        ),
      ).toBe(2);

      expect(order).toEqual([
        `paged ${PRIMARY}`,
        `paged ${DATABASE}`,
        `paged ${OBSERVERS} as observers`,
        // The first write failed; the next run writes it, paging nobody again.
        "entry written",
      ]);
      expect(pageObservers.mock.calls[1]![0].policyIds).toEqual([]);
      expectNamedOnce(["Primary", "Database"]);
    });
  },
);
