import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../Server/Services/IncidentService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallNotRunOnCreate from "../../../Server/Utils/OnCall/OnCallNotRunOnCreate";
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
 * A NEW RECORD CREATED ALREADY ACKNOWLEDGED OR RESOLVED SAYS ONCE IN ITS
 * FEED THAT NOBODY WAS PAGED, HOWEVER ITS RUNS STOP (#13554).
 *
 * An incident, an alert or an episode of either kind created already
 * acknowledged or resolved pages nobody, and its feed says so instead:
 * "No one was paged", naming its on-call policies (OnCallNotRunOnCreate).
 * Its on-call fan-out claims the start of those policies first
 * (OnCallPoliciesStart, #12323), then writes the line. A run that found the
 * start claimed wrote nothing: it took the claim to mean the line was in. A
 * run that stopped between the two - the follow-up job's own, or that of the
 * server that made the record - or whose write failed, which was logged and
 * dropped, left the feed without it for good, and nobody could tell from it
 * why nobody was paged. As #13540 did for an alert whose pages a grouping
 * rule skipped: a run that finds the start claimed writes the line unless
 * the feed has it, and a write that fails fails the step, which the job runs
 * again.
 *
 * Each record's own fan-out runs as its follow-up job's paging step runs it
 * when it takes over the record's steps (takeOverCreated): one step, not
 * caught, run again from where it failed, up to the job's attempts. What the
 * database holds - the claim of the start, the record's feed - is stood in,
 * read as the database reads it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13554000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13554000-0000-4000-8000-000000000002",
);
const PRIMARY: string = "13554000-0000-4000-8000-00000000000a";

// The `%...%` around what a case-insensitive LIKE looks for.
const LIKE_WILDCARDS: RegExp = /^%|%$/g;

type AnyFunction = (...args: Array<unknown>) => Promise<unknown>;

type FanOut = (
  record: unknown,
  stage: StartingStage,
  paging: OnCallRulesPaging,
) => Promise<void>;

type CreatedRecord = Incident | Alert | AlertEpisode | IncidentEpisode;

interface RecordKind {
  name: string;
  service: unknown;
  // Its on-call fan-out.
  fanOut: string;
  record: () => CreatedRecord;
  // An episode's fan-out reads its policies back: they may not be loaded.
  readsItsPolicies: boolean;
  feedService: unknown;
  // Its feed's columns: the one that names the record, and its event type.
  recordKey: string;
  eventTypeKey: string;
  onCallEventType: string;
  // What the line calls it.
  noun: string;
}

function withItsPolicy<T extends CreatedRecord>(record: T): T {
  record.id = RECORD_ID;
  record.projectId = PROJECT_ID;

  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = PRIMARY;
  record.onCallDutyPolicies = [policy];

  return record;
}

const KINDS: Array<RecordKind> = [
  {
    name: "incident",
    service: IncidentService,
    fanOut: "executeOnCallDutyPoliciesAsync",
    record: (): CreatedRecord => {
      return withItsPolicy(new Incident());
    },
    readsItsPolicies: false,
    feedService: IncidentFeedService,
    recordKey: "incidentId",
    eventTypeKey: "incidentFeedEventType",
    onCallEventType: IncidentFeedEventType.OnCallPolicy,
    noun: "incident",
  },
  {
    name: "alert",
    service: AlertService,
    fanOut: "executeAlertOnCallDutyPoliciesAsync",
    record: (): CreatedRecord => {
      return withItsPolicy(new Alert());
    },
    readsItsPolicies: false,
    feedService: AlertFeedService,
    recordKey: "alertId",
    eventTypeKey: "alertFeedEventType",
    onCallEventType: AlertFeedEventType.OnCallPolicy,
    noun: "alert",
  },
  {
    name: "alert episode",
    service: AlertEpisodeService,
    fanOut: "executeEpisodeOnCallDutyPoliciesAsync",
    record: (): CreatedRecord => {
      return withItsPolicy(new AlertEpisode());
    },
    readsItsPolicies: true,
    feedService: AlertEpisodeFeedService,
    recordKey: "alertEpisodeId",
    eventTypeKey: "alertEpisodeFeedEventType",
    onCallEventType: AlertEpisodeFeedEventType.OnCallPolicy,
    noun: "episode",
  },
  {
    name: "incident episode",
    service: IncidentEpisodeService,
    fanOut: "executeEpisodeOnCallDutyPoliciesAsync",
    record: (): CreatedRecord => {
      return withItsPolicy(new IncidentEpisode());
    },
    readsItsPolicies: true,
    feedService: IncidentEpisodeFeedService,
    recordKey: "incidentEpisodeId",
    eventTypeKey: "incidentEpisodeFeedEventType",
    onCallEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
    noun: "episode",
  },
];

// A row of a record's feed, as the database holds it.
interface FeedRow {
  recordId: string;
  projectId: string;
  eventType: string;
  text: string;
}

// Whether the start of its on-call policies is claimed, as its row holds it.
let marked: boolean = false;
// Its feed, as the database holds it.
let feedRows: Array<FeedRow> = [];
// How many of the next writes to its feed fail, and of the next reads.
let writesToFail: number = 0;
let readsToFail: number = 0;
// How often its feed was read.
let feedReads: number = 0;

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;

function asStubbed(target: unknown): Record<string, AnyFunction> {
  return target as Record<string, AnyFunction>;
}

/*
 * The feed read as the database reads it: the record's own entries of the
 * kind asked for, in its project, whose text has what the query looks for
 * (the `%...%` of its case-insensitive LIKE). A read that looks for no text
 * finds nothing here: it could not tell the line from any other on-call
 * entry.
 */
function feedRowsAsRead(
  kind: RecordKind,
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
 * What the record's fan-out reads and writes, as the database answers:
 * the start of its policies claimed only while unclaimed, none of them run
 * before, their names, its policies read back for an episode, and its feed -
 * written and read as above, the next writes or reads failing when a test
 * says so. Nobody is paged: the pages are watched, not sent.
 */
function standInDatabase(kind: RecordKind): void {
  marked = false;
  feedRows = [];
  writesToFail = 0;
  readsToFail = 0;
  feedReads = 0;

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
    .mockResolvedValue([]);
  jest
    .spyOn(OnCallDutyPolicyService, "findBy")
    .mockImplementation(async (): Promise<Array<OnCallDutyPolicy>> => {
      const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
      policy._id = PRIMARY;
      policy.name = "Primary";
      return [policy];
    });
  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockResolvedValue(undefined);

  if (kind.readsItsPolicies) {
    jest
      .spyOn(asStubbed(kind.service), "findOneById")
      .mockResolvedValue(kind.record());
  }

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

function noPaging(): OnCallRulesPaging {
  return {
    addedPolicyIds: [],
    observerPolicyIds: [],
    holds: new Map<string, OnCallRulePagingHold>(),
  };
}

/*
 * The record's follow-up job taking over its steps, run again from the
 * progress it saved whenever a run throws, as the queue runs it, up to its
 * attempts. Its paging step runs the record's fan-out, uncaught, as
 * takeOverCreated runs it. How many runs it took.
 */
async function runJobUntilItSucceeds(
  kind: RecordKind,
  stage: StartingStage,
): Promise<number> {
  const fanOut: FanOut = (
    asStubbed(kind.service)[kind.fanOut] as unknown as FanOut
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
        return fanOut(kind.record(), stage, noPaging());
      });

      return run;
    } catch {
      // The queue runs it again, from the first step not done.
    }
  }

  throw new Error("The job never got to the end of its steps");
}

describe.each(KINDS)(
  "a new $name created already acknowledged or resolved: its feed says once that nobody was paged (#13554)",
  (kind: RecordKind) => {
    beforeEach(() => {
      standInDatabase(kind);
    });

    // Nobody paged, and its feed says why, once.
    function expectSaidOnce(stage: StartingStage): void {
      expect(executePolicy).not.toHaveBeenCalled();

      const entries: Array<FeedRow> = feedRows.filter(
        (row: FeedRow): boolean => {
          return row.text.includes("No one was paged.");
        },
      );

      expect(entries).toEqual([
        {
          recordId: RECORD_ID.toString(),
          projectId: PROJECT_ID.toString(),
          eventType: kind.onCallEventType,
          text: `📞 **No one was paged.** This ${kind.noun} was created already ${
            stage === StartingStage.Resolved ? "resolved" : "acknowledged"
          }, so its on-call policy **Primary** was not run.`,
        },
      ]);
    }

    test("its first run writes the entry once, and does not look for it first", async () => {
      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(1);

      expectSaidOnce(StartingStage.Acknowledged);
      expect(feedReads).toBe(0);
    });

    test("REGRESSION: its first write fails: the paging step fails with it, and the job's next run writes the entry", async () => {
      writesToFail = 1;

      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(2);

      expectSaidOnce(StartingStage.Acknowledged);
    });

    test("REGRESSION: a run that stopped after claiming the start, before the entry: the next run writes it", async () => {
      jest
        .spyOn(OnCallNotRunOnCreate, "createFeedItem")
        .mockRejectedValueOnce(new Error("The worker stopped"));

      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(2);

      expect(marked).toBe(true);
      expectSaidOnce(StartingStage.Acknowledged);
    });

    test.each([StartingStage.Acknowledged, StartingStage.Resolved])(
      "REGRESSION: created %s, taken over from the server that made it, which claimed the start and stopped before the entry: the job writes it",
      async (stage: StartingStage) => {
        // The server that made it claimed the start, then stopped.
        marked = true;

        expect(await runJobUntilItSucceeds(kind, stage)).toBe(1);

        expectSaidOnce(stage);
      },
    );

    test("REGRESSION: a read of its feed that fails fails the step: the job's next run reads it again, and writes the entry", async () => {
      marked = true;
      readsToFail = 1;

      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(2);

      expect(feedReads).toBe(2);
      expectSaidOnce(StartingStage.Acknowledged);
    });

    test("its steps run again from the start - a take-over after a server that wrote the entry - and its feed still says it once", async () => {
      // Every step, as where it was made, the entry written.
      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(1);
      // Then every step again, its job knowing none of them done.
      expect(
        await runJobUntilItSucceeds(kind, StartingStage.Acknowledged),
      ).toBe(1);

      expect(feedReads).toBe(1);
      expectSaidOnce(StartingStage.Acknowledged);
    });
  },
);

/*
 * A FEED ENTRY ITS CALLER WRITES AGAIN (#13554).
 *
 * A record's feed entry that cannot be written is logged and dropped: most
 * are not worth stopping for. The line that says nobody was paged is
 * written again by the next run of its record's paging step, so its write
 * throws instead (throwIfNotWritten), in the feed of each kind of record,
 * as the alert's did for the entry that says a grouping rule skipped its
 * pages (#13540) - but not for a Slack or Microsoft Teams post that fails:
 * the entry is in.
 */
interface FeedKind {
  name: string;
  service: unknown;
  // Writes one entry: createIncidentFeedItem and the like.
  write: string;
  entry: () => Record<string, unknown>;
}

const FEEDS: Array<FeedKind> = [
  {
    name: "incident",
    service: IncidentFeedService,
    write: "createIncidentFeedItem",
    entry: (): Record<string, unknown> => {
      return {
        incidentId: RECORD_ID,
        projectId: PROJECT_ID,
        incidentFeedEventType: IncidentFeedEventType.OnCallPolicy,
        feedInfoInMarkdown: "📞 **No one was paged.**",
      };
    },
  },
  {
    name: "alert",
    service: AlertFeedService,
    write: "createAlertFeedItem",
    entry: (): Record<string, unknown> => {
      return {
        alertId: RECORD_ID,
        projectId: PROJECT_ID,
        alertFeedEventType: AlertFeedEventType.OnCallPolicy,
        feedInfoInMarkdown: "📞 **No one was paged.**",
      };
    },
  },
  {
    name: "alert episode",
    service: AlertEpisodeFeedService,
    write: "createAlertEpisodeFeedItem",
    entry: (): Record<string, unknown> => {
      return {
        alertEpisodeId: RECORD_ID,
        projectId: PROJECT_ID,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.OnCallPolicy,
        feedInfoInMarkdown: "📞 **No one was paged.**",
      };
    },
  },
  {
    name: "incident episode",
    service: IncidentEpisodeFeedService,
    write: "createIncidentEpisodeFeedItem",
    entry: (): Record<string, unknown> => {
      return {
        incidentEpisodeId: RECORD_ID,
        projectId: PROJECT_ID,
        incidentEpisodeFeedEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
        feedInfoInMarkdown: "📞 **No one was paged.**",
      };
    },
  },
];

describe.each(FEEDS)(
  "the $name feed: an entry its caller writes again (#13554)",
  (feed: FeedKind) => {
    function write(entry: Record<string, unknown>): Promise<unknown> {
      return asStubbed(feed.service)[feed.write]!.call(feed.service, entry);
    }

    test("an entry that cannot be written is dropped, as ever, unless its caller writes it again: then the write throws", async () => {
      jest
        .spyOn(asStubbed(feed.service), "create")
        .mockRejectedValue(new Error("The database is gone"));

      await expect(write(feed.entry())).resolves.toBeUndefined();

      await expect(
        write({ ...feed.entry(), throwIfNotWritten: true }),
      ).rejects.toThrow("The database is gone");
    });

    test("once the entry is in, a Slack or Microsoft Teams post that fails throws nothing", async () => {
      const created: SpyInstance<AnyFunction> = jest
        .spyOn(asStubbed(feed.service), "create")
        .mockImplementation((async (createBy: {
          data: unknown;
        }): Promise<unknown> => {
          return createBy.data;
        }) as never);
      jest
        .spyOn(asStubbed(feed.service), "sendWorkspaceNotification")
        .mockRejectedValue(new Error("Slack is gone"));

      await expect(
        write({
          ...feed.entry(),
          workspaceNotification: { sendWorkspaceNotification: true },
          throwIfNotWritten: true,
        }),
      ).resolves.toBeUndefined();

      expect(created).toHaveBeenCalledTimes(1);
    });
  },
);
