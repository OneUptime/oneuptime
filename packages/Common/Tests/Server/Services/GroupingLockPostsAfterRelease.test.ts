import Queue, { QueueJob } from "../../../Server/Infrastructure/Queue";
import readEpisodesAgainAsFound from "../TestingUtils/EpisodeReadAgainAsFound";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService, {
  GroupingResult,
} from "../../../Server/Services/AlertGroupingEngineService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import EpisodeMembersAddedPost, {
  EPISODE_MEMBERS_ADDED_POST_JOB,
} from "../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import EpisodeMembersBatch from "../../../Server/Utils/Episode/EpisodeMembersBatch";
import logger from "../../../Server/Utils/Logger";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import Alert from "../../../Models/DatabaseModels/Alert";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../TestingUtils/Redis/FakeFollowUpLineRedis";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * THE GROUPING LOCK HOLDS NO SLACK OR MICROSOFT TEAMS POST (#12325).
 *
 * Every alert or incident a grouping rule matches takes its group's lock
 * (per project, rule and grouping key) while it joins or opens the group's
 * episode. Its "added" entry was written under the lock, and with it the
 * entry's Slack and Microsoft Teams post, awaited. In a storm every other
 * record of the group waited behind each post, and one still waiting after
 * the lock's minute was left out of the episode. Each waiting record asked
 * Valkey for the lock every 10 ms.
 *
 * Now the entry is written under the lock, in its place in the feed, and
 * its post is sent once the lock is given back (FeedPostLater). The lock is
 * asked for every 100 ms.
 *
 * And a storm's records are posted once (AC 3): each record a rule adds
 * waits in its episode's line, in Valkey, and the episode's job writes one
 * entry naming every record of the window, and posts it once
 * (EpisodeMembersAddedPost). Without the line - no Valkey, as most of these
 * tests run - each is written and posted as above.
 *
 * The engines run as written, down to the feed service's write and the
 * workspace sender. The reads and writes around them are stubbed, and the
 * lock is an in-process one: like Valkey's, it lets one holder in at a time
 * and gives up on a waiter after its acquire timeout. The line is an
 * in-memory Valkey (FakeFollowUpLineRedis), and the queue a spy.
 */

type AnyFunction = (...args: Array<unknown>) => unknown;
type GroupedRecord = Alert | Incident;
type Sender = (data: JSONObject) => Promise<void>;

const PROJECT_ID: ObjectID = ObjectID.generate();
const RULE_ID: ObjectID = ObjectID.generate();
const EPISODE_ID: ObjectID = ObjectID.generate();
const SEVERITY_ID: ObjectID = ObjectID.generate();

interface Kind {
  name: string;
  plural: string;
  engine: Record<string, AnyFunction>;
  matchMethod: string;
  waitingMethod: string;
  memberService: Record<string, AnyFunction>;
  episodeService: Record<string, AnyFunction>;
  recordService: Record<string, AnyFunction>;
  feedService: Record<string, AnyFunction>;
  // The episode's count, up by those added, with its last-added time.
  countMethod: string;
  // Its episode's "added" line's kind (EpisodeMembersAddedPost).
  memberType: CreatedRecordType;
  namespace: string;
  newRecord: (withSeverity: boolean) => GroupedRecord;
  newRule: (waitsFor: number) => AlertGroupingRule | IncidentGroupingRule;
  group: (record: GroupedRecord) => Promise<GroupingResult>;
  writeEntry: (data: {
    postWorkspaceNotificationLater?:
      | ((post: () => Promise<void>) => void)
      | undefined;
  }) => Promise<void>;
}

const KINDS: Array<Kind> = [
  {
    name: "alert",
    plural: "alerts",
    engine: AlertGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    matchMethod: "doesAlertMatchRule",
    waitingMethod: "findAlertsWaitingForEpisode",
    memberService: AlertEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeService: AlertEpisodeService as unknown as Record<
      string,
      AnyFunction
    >,
    recordService: AlertService as unknown as Record<string, AnyFunction>,
    feedService: AlertEpisodeFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    countMethod: "countAlertsAdded",
    memberType: CreatedRecordType.Alert,
    namespace: "AlertGroupingEngine.groupAlertWithRule",
    newRecord: (withSeverity: boolean): Alert => {
      const alert: Alert = new Alert();
      alert._id = ObjectID.generate().toString();
      alert.projectId = PROJECT_ID;
      alert.title = "Checkout is down";
      alert.alertNumber = 42;
      if (withSeverity) {
        alert.alertSeverityId = SEVERITY_ID;
      }
      return alert;
    },
    newRule: (waitsFor: number): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule._id = RULE_ID.toString();
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout";
      rule.enableMinimumAlertCount = waitsFor > 1;
      rule.minimumAlertCount = waitsFor;
      return rule;
    },
    group: (record: GroupedRecord): Promise<GroupingResult> => {
      return AlertGroupingEngineService.processAlert(record as Alert, {});
    },
    writeEntry: (data: {
      postWorkspaceNotificationLater?:
        | ((post: () => Promise<void>) => void)
        | undefined;
    }): Promise<void> => {
      return AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: EPISODE_ID,
        projectId: PROJECT_ID,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.AlertAdded,
        feedInfoInMarkdown: "**ALT-42** added to episode",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          leadWithAuthor: true,
        },
        postWorkspaceNotificationLater: data.postWorkspaceNotificationLater,
      });
    },
  },
  {
    name: "incident",
    plural: "incidents",
    engine: IncidentGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    matchMethod: "doesIncidentMatchRule",
    waitingMethod: "findIncidentsWaitingForEpisode",
    memberService: IncidentEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeService: IncidentEpisodeService as unknown as Record<
      string,
      AnyFunction
    >,
    recordService: IncidentService as unknown as Record<string, AnyFunction>,
    feedService: IncidentEpisodeFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    countMethod: "countIncidentsAdded",
    memberType: CreatedRecordType.Incident,
    namespace: "IncidentGroupingEngine.groupIncidentWithRule",
    newRecord: (withSeverity: boolean): Incident => {
      const incident: Incident = new Incident();
      incident._id = ObjectID.generate().toString();
      incident.projectId = PROJECT_ID;
      incident.title = "Checkout is down";
      incident.incidentNumber = 42;
      if (withSeverity) {
        incident.incidentSeverityId = SEVERITY_ID;
      }
      return incident;
    },
    newRule: (waitsFor: number): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule._id = RULE_ID.toString();
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout";
      rule.enableMinimumIncidentCount = waitsFor > 1;
      rule.minimumIncidentCount = waitsFor;
      return rule;
    },
    group: (record: GroupedRecord): Promise<GroupingResult> => {
      return IncidentGroupingEngineService.processIncident(
        record as Incident,
        {},
      );
    },
    writeEntry: (data: {
      postWorkspaceNotificationLater?:
        | ((post: () => Promise<void>) => void)
        | undefined;
    }): Promise<void> => {
      return IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: EPISODE_ID,
        projectId: PROJECT_ID,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.IncidentAdded,
        feedInfoInMarkdown: "**INC-42** added to episode",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          leadWithAuthor: true,
        },
        postWorkspaceNotificationLater: data.postWorkspaceNotificationLater,
      });
    },
  },
];

/*
 * The group's lock, in process: one holder at a time, the next waiter let
 * in as it is given back, and a waiter given up on after its acquire
 * timeout - as Semaphore.lock throws then.
 */
class GroupLock {
  public holders: number = 0;
  public mostAtOnce: number = 0;
  private waiting: Array<() => void> = [];
  private isHeld: boolean = false;

  public constructor(private acquireTimeoutMs: number) {}

  public async acquire(): Promise<void> {
    if (this.isHeld) {
      await new Promise<void>(
        (resolve: () => void, reject: (error: Error) => void) => {
          const letIn: () => void = (): void => {
            clearTimeout(timer);
            resolve();
          };
          const timer: NodeJS.Timeout = setTimeout(() => {
            this.waiting = this.waiting.filter((each: () => void) => {
              return each !== letIn;
            });
            reject(new Error("Timeout acquiring the group's lock"));
          }, this.acquireTimeoutMs);
          this.waiting.push(letIn);
        },
      );
    }

    this.isHeld = true;
    this.holders++;
    this.mostAtOnce = Math.max(this.mostAtOnce, this.holders);
  }

  public release(): void {
    this.holders--;
    const next: (() => void) | undefined = this.waiting.shift();

    if (next) {
      next();
      return;
    }

    this.isHeld = false;
  }
}

// A job queued on the follow-up queue: its name and data.
interface QueuedJob {
  name: string;
  data: JSONObject;
  options: JSONObject;
}

interface Run {
  events: Array<string>;
  lock: GroupLock;
  lockOptions: Array<JSONObject>;
  // The episodes' membership locks taken and given back.
  episodeLocks: { taken: number; released: number };
  creates: Array<{ miscDataProps?: JSONObject | undefined }>;
  postsAtOnce: { now: number; most: number };
  // What each entry written says.
  entries: Array<string>;
  jobs: Array<QueuedJob>;
}

function stub(
  kind: Kind,
  options: {
    records: Array<GroupedRecord>;
    sender: Sender;
    waitsFor?: number | undefined;
    waiting?: Array<GroupedRecord> | undefined;
    acquireTimeoutMs?: number | undefined;
    // The episodes' "added" lines, in Valkey; none - no Valkey - when not given.
    line?: FakeFollowUpLineRedis | undefined;
  },
): Run {
  const run: Run = {
    events: [],
    lock: new GroupLock(options.acquireTimeoutMs || 60_000),
    lockOptions: [],
    episodeLocks: { taken: 0, released: 0 },
    creates: [],
    postsAtOnce: { now: 0, most: 0 },
    entries: [],
    jobs: [],
  };

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return (options.line || null) as unknown as ClientType | null;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return Boolean(options.line);
  });
  jest.spyOn(RecordCreatedFollowUp, "getPriority").mockResolvedValue(1);
  jest.spyOn(Queue, "addJob").mockImplementation((async (
    _queueName: string,
    _jobId: string,
    name: string,
    data: JSONObject,
    jobOptions: JSONObject,
  ) => {
    run.jobs.push({ name: name, data: data, options: jobOptions });
    return {};
  }) as never);
  const recordsById: Map<string, GroupedRecord> = new Map();

  for (const record of [...options.records, ...(options.waiting || [])]) {
    recordsById.set(record.id!.toString(), record);
  }

  jest
    .spyOn(RuleSetCache, "findEnabledRules")
    .mockResolvedValue([kind.newRule(options.waitsFor || 1)] as never);
  jest.spyOn(kind.engine, kind.matchMethod).mockResolvedValue(true as never);
  jest
    .spyOn(kind.engine, "buildGroupingKey")
    .mockResolvedValue("checkout" as never);
  jest
    .spyOn(kind.memberService, "findHoldingEpisodeId")
    .mockResolvedValue(null as never);

  // An open episode to join - or none, for a rule that waits.
  jest
    .spyOn(kind.engine, "findMatchingActiveEpisode")
    .mockResolvedValue(
      ((options.waitsFor || 1) > 1 ? null : { id: EPISODE_ID }) as never,
    );
  jest
    .spyOn(kind.engine, kind.waitingMethod)
    .mockResolvedValue((options.waiting || []) as never);
  jest
    .spyOn(kind.engine, "createNewEpisode")
    .mockResolvedValue({ id: EPISODE_ID } as never);
  jest
    .spyOn(kind.engine, "waitForEpisode")
    .mockResolvedValue(undefined as never);

  jest.spyOn(Semaphore, "lock").mockImplementation((async (
    data: JSONObject,
  ) => {
    /*
     * The episode's membership lock, taken inside the group's to join it
     * (EpisodeMembershipLock, #13294): counted on its own, not the group's.
     */
    if (String(data["namespace"]).endsWith(".membership")) {
      run.episodeLocks.taken++;
      return { key: "episode", isEpisodeLock: true };
    }

    run.lockOptions.push(data);
    await run.lock.acquire();
    run.events.push("lock");
    return { key: "checkout" };
  }) as never);
  jest.spyOn(Semaphore, "release").mockImplementation((async (mutex: {
    isEpisodeLock?: boolean;
  }) => {
    if (mutex?.isEpisodeLock) {
      run.episodeLocks.released++;
      return;
    }

    run.events.push("release");
    run.lock.release();
  }) as never);
  readEpisodesAgainAsFound(kind.engine);

  jest
    .spyOn(kind.memberService, "create")
    .mockImplementation((async (createBy: {
      data: unknown;
      miscDataProps?: JSONObject | undefined;
    }) => {
      run.events.push("member");
      run.creates.push({ miscDataProps: createBy.miscDataProps });
      return createBy.data;
    }) as never);
  jest
    .spyOn(kind.episodeService, kind.countMethod)
    .mockImplementation((async () => {
      run.events.push("count");
    }) as never);
  jest
    .spyOn(kind.episodeService, "updateEpisodeSeverity")
    .mockImplementation((async () => {
      run.events.push("severity");
    }) as never);

  /*
   * The records the entry names, read by their ids: a QueryHelper.any
   * filter, a TypeORM Raw operator with the ids as its one parameter.
   */
  jest.spyOn(kind.recordService, "findBy").mockImplementation((async (findBy: {
    query: JSONObject;
  }) => {
    const parameters: Record<string, unknown> =
      (
        findBy.query["_id"] as unknown as {
          objectLiteralParameters?: Record<string, unknown>;
        }
      )?.objectLiteralParameters || {};
    const value: unknown = Object.values(parameters)[0];
    const ids: Array<unknown> = Array.isArray(value) ? value : [];
    return ids
      .map((id: unknown) => {
        return recordsById.get(String(id));
      })
      .filter((record: GroupedRecord | undefined) => {
        return Boolean(record);
      });
  }) as never);

  // The entry's own row.
  jest.spyOn(kind.feedService, "create").mockImplementation((async (createBy: {
    data: { feedInfoInMarkdown?: string };
  }) => {
    run.events.push("entry");
    run.entries.push(createBy.data.feedInfoInMarkdown || "");
    return createBy.data;
  }) as never);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation((async (data: JSONObject) => {
      run.events.push("post");
      run.postsAtOnce.now++;
      run.postsAtOnce.most = Math.max(
        run.postsAtOnce.most,
        run.postsAtOnce.now,
      );

      try {
        await options.sender(data);
      } finally {
        run.postsAtOnce.now--;
      }
    }) as never);

  return run;
}

function answersAfter(ms: number): Sender {
  return (): Promise<void> => {
    return new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, ms);
    });
  };
}

async function waitUntil(isDone: () => boolean): Promise<void> {
  const until: number = Date.now() + 10_000;

  while (!isDone() && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 5);
    });
  }
}

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as Mock).mockClear();
});

describe.each(KINDS)("the $name grouping lock (#12325)", (kind: Kind) => {
  test("is asked for every 100 ms, not redis-semaphore's 10 ms - with the timeouts it had", async () => {
    const run: Run = stub(kind, {
      records: [kind.newRecord(false)],
      sender: answersAfter(0),
    });

    await kind.group(kind.newRecord(false));

    expect(run.lockOptions).toEqual([
      expect.objectContaining({
        namespace: kind.namespace,
        retryInterval: 100,
        lockTimeout: 30000,
        acquireTimeout: 60000,
      }),
    ]);
  });

  test(`joining an open episode: the "${kind.name} added" entry is written while the lock is held, in its place - and posted only once the lock is given back`, async () => {
    const record: GroupedRecord = kind.newRecord(true);
    const run: Run = stub(kind, { records: [record], sender: answersAfter(0) });

    const result: GroupingResult = await kind.group(record);

    expect(result).toEqual({
      grouped: true,
      episodeId: EPISODE_ID,
      isNewEpisode: false,
    });
    expect(run.events).toEqual([
      "lock",
      "member",
      "count",
      "entry",
      "severity",
      "release",
      "post",
    ]);

    // The member's hook leaves the episode's side to the engine.
    expect(run.creates).toEqual([
      { miscDataProps: EpisodeMembersBatch.getMiscDataProps() },
    ]);

    // Joined holding the episode's membership lock too, given back (#13294).
    expect(run.episodeLocks).toEqual({ taken: 1, released: 1 });
  });

  test(`a post that never answers holds no other ${kind.name} of the group: the next joins the episode, and posts, while it waits`, async () => {
    let answerFirst: () => void = () => {};
    let posts: number = 0;
    const first: GroupedRecord = kind.newRecord(false);
    const second: GroupedRecord = kind.newRecord(false);
    const run: Run = stub(kind, {
      records: [first, second],
      sender: (): Promise<void> => {
        posts++;

        if (posts === 1) {
          return new Promise<void>((resolve: () => void) => {
            answerFirst = resolve;
          });
        }

        return Promise.resolve();
      },
    });

    const firstGrouped: Promise<GroupingResult> = kind.group(first);
    await waitUntil(() => {
      return posts === 1;
    });

    // The first's post hangs; its lock was given back before it.
    expect(run.events).toEqual([
      "lock",
      "member",
      "count",
      "entry",
      "release",
      "post",
    ]);

    expect((await kind.group(second)).grouped).toBe(true);
    expect(posts).toBe(2);

    answerFirst();
    expect((await firstGrouped).grouped).toBe(true);
    expect(run.lock.mostAtOnce).toBe(1);
  });

  test(`a post that fails is logged, and the ${kind.name} is grouped all the same`, async () => {
    const record: GroupedRecord = kind.newRecord(false);
    stub(kind, {
      records: [record],
      sender: (): Promise<void> => {
        return Promise.reject(new Error("Slack answered 500"));
      },
    });

    expect((await kind.group(record)).grouped).toBe(true);
    expect(logger.error).toHaveBeenCalledWith(
      "Error in sending notification to slack and teams",
      expect.anything(),
    );
  });

  test(`REGRESSION (AC 1): 1,000 ${kind.plural} of one group, with a Slack that takes 1 s a post, are all grouped within seconds - one holding the lock at a time, the posts after it`, async () => {
    const records: Array<GroupedRecord> = [];

    for (let i: number = 0; i < 1000; i++) {
      records.push(kind.newRecord(true));
    }

    /*
     * A waiter is given up on after 10 s - the engine's minute, scaled
     * down. With each post sent under the lock, the group moved one record
     * a second: ten were grouped, and the rest left out.
     */
    const run: Run = stub(kind, {
      records: records,
      sender: answersAfter(1000),
      acquireTimeoutMs: 10_000,
    });
    const startedAt: number = Date.now();

    const results: Array<GroupingResult> = await Promise.all(
      records.map((record: GroupedRecord) => {
        return kind.group(record);
      }),
    );

    expect(
      results.filter((result: GroupingResult) => {
        return result.grouped;
      }),
    ).toHaveLength(1000);
    expect(Date.now() - startedAt).toBeLessThan(10_000);
    expect(run.lock.mostAtOnce).toBe(1);

    // Every record's post, sent side by side once its lock was given back.
    expect(
      run.events.filter((event: string) => {
        return event === "post";
      }),
    ).toHaveLength(1000);
    expect(run.postsAtOnce.most).toBeGreaterThan(1);
  }, 30_000);

  test(`the ${kind.plural} that waited for an episode, added together as it opens: their one entry is written while the lock is held, and posted once it is given back`, async () => {
    const waiting: GroupedRecord = kind.newRecord(false);
    const record: GroupedRecord = kind.newRecord(false);
    const run: Run = stub(kind, {
      records: [record],
      waiting: [waiting],
      waitsFor: 2,
      sender: answersAfter(0),
    });

    const result: GroupingResult = await kind.group(record);

    expect(result).toEqual({
      grouped: true,
      episodeId: EPISODE_ID,
      isNewEpisode: true,
    });
    expect(run.events).toEqual([
      "lock",
      "member",
      "member",
      "count",
      "entry",
      "release",
      "post",
    ]);
  });
});

/*
 * The episode's job, as the follow-up queue's worker runs it: the last one
 * asked for, which is the one BullMQ keeps - one per episode.
 */
async function runEpisodeJob(run: Run): Promise<void> {
  const job: QueuedJob | undefined = run.jobs[run.jobs.length - 1];

  expect(job?.name).toBe(EPISODE_MEMBERS_ADDED_POST_JOB);

  await RecordCreatedFollowUpRun.run({
    name: job!.name,
    data: job!.data,
    opts: { attempts: EpisodeMembersAddedPost.JOB_ATTEMPTS },
    attemptsMade: 0,
  } as unknown as QueueJob);
}

function entriesAndPosts(run: Run): Array<string> {
  return run.events.filter((event: string): boolean => {
    return event === "entry" || event === "post";
  });
}

describe.each(KINDS)(
  'the $name episode\'s "added" line: one message an episode a window (#12325, AC 3)',
  (kind: Kind) => {
    function lineOf(line: FakeFollowUpLineRedis): Array<string> {
      return line.members(
        EpisodeMembersAddedPost.getLineKey(kind.memberType, EPISODE_ID),
      );
    }

    test(`joining an open episode: the ${kind.name} waits in the episode's line - no entry is written or posted, under the lock or after it - and the episode's job is asked for`, async () => {
      const line: FakeFollowUpLineRedis = new FakeFollowUpLineRedis();
      const record: GroupedRecord = kind.newRecord(true);
      const run: Run = stub(kind, {
        records: [record],
        sender: answersAfter(0),
        line: line,
      });

      expect((await kind.group(record)).grouped).toBe(true);

      expect(run.events).toEqual([
        "lock",
        "member",
        "count",
        "severity",
        "release",
      ]);
      expect(lineOf(line)).toEqual([record.id!.toString()]);
      expect(run.jobs).toHaveLength(1);
      expect(run.jobs[0]!.name).toBe(EPISODE_MEMBERS_ADDED_POST_JOB);
      expect(run.jobs[0]!.options["deduplication"]).toEqual({
        id: EpisodeMembersAddedPost.getDeduplicationId(
          kind.memberType,
          EPISODE_ID,
        ),
        keepLastIfActive: true,
      });

      // Its job writes the entry, filed when it was added, and posts it.
      await runEpisodeJob(run);
      expect(entriesAndPosts(run)).toEqual(["entry", "post"]);
      expect(lineOf(line)).toEqual([]);
    });

    test(`REGRESSION (AC 3): 1,000 ${kind.plural} of one group are one message - one entry naming them all, posted once - not one each`, async () => {
      const line: FakeFollowUpLineRedis = new FakeFollowUpLineRedis();
      const records: Array<GroupedRecord> = [];

      for (let i: number = 0; i < 1000; i++) {
        records.push(kind.newRecord(true));
      }

      const run: Run = stub(kind, {
        records: records,
        sender: answersAfter(0),
        line: line,
      });

      const results: Array<GroupingResult> = await Promise.all(
        records.map((record: GroupedRecord) => {
          return kind.group(record);
        }),
      );

      expect(
        results.filter((result: GroupingResult) => {
          return result.grouped;
        }),
      ).toHaveLength(1000);

      // Nothing written or posted as they were grouped: they wait in the line.
      expect(entriesAndPosts(run)).toEqual([]);
      expect(lineOf(line)).toHaveLength(1000);

      // Each asked for the episode's one job: BullMQ keeps one per episode.
      expect(
        new Set(
          run.jobs.map((job: QueuedJob): string => {
            return JSON.stringify(job.options["deduplication"]);
          }),
        ),
      ).toEqual(
        new Set([
          JSON.stringify({
            id: EpisodeMembersAddedPost.getDeduplicationId(
              kind.memberType,
              EPISODE_ID,
            ),
            keepLastIfActive: true,
          }),
        ]),
      );

      await runEpisodeJob(run);

      expect(entriesAndPosts(run)).toEqual(["entry", "post"]);
      expect(run.entries).toHaveLength(1);
      expect(run.entries[0]).toContain(
        `**1000 ${kind.plural}** added to episode`,
      );
      expect(lineOf(line)).toEqual([]);
    }, 30_000);

    test(`the ${kind.plural} that waited for an episode, added together as it opens, wait in its line too: one entry for them and those that follow`, async () => {
      const line: FakeFollowUpLineRedis = new FakeFollowUpLineRedis();
      const waiting: GroupedRecord = kind.newRecord(false);
      const record: GroupedRecord = kind.newRecord(false);
      const run: Run = stub(kind, {
        records: [record],
        waiting: [waiting],
        waitsFor: 2,
        sender: answersAfter(0),
        line: line,
      });

      expect(await kind.group(record)).toEqual({
        grouped: true,
        episodeId: EPISODE_ID,
        isNewEpisode: true,
      });
      expect(run.events).toEqual([
        "lock",
        "member",
        "member",
        "count",
        "release",
      ]);
      expect([...lineOf(line)].sort()).toEqual(
        [waiting.id!.toString(), record.id!.toString()].sort(),
      );

      await runEpisodeJob(run);
      expect(entriesAndPosts(run)).toEqual(["entry", "post"]);
      expect(run.entries[0]).toContain(`**2 ${kind.plural}** added to episode`);
    });

    test(`the follow-up queue turned off (RECORD_CREATED_FOLLOW_UP_IN_QUEUE=false): each ${kind.name} is written and posted as it is added, as before`, async () => {
      const line: FakeFollowUpLineRedis = new FakeFollowUpLineRedis();
      const record: GroupedRecord = kind.newRecord(true);
      const run: Run = stub(kind, {
        records: [record],
        sender: answersAfter(0),
        line: line,
      });
      jest.spyOn(RecordCreatedFollowUp, "isEnabled").mockReturnValue(false);

      expect((await kind.group(record)).grouped).toBe(true);

      expect(run.events).toEqual([
        "lock",
        "member",
        "count",
        "entry",
        "severity",
        "release",
        "post",
      ]);
      expect(line.calls).toEqual([]);
      expect(run.jobs).toEqual([]);
    });
  },
);

describe.each(KINDS)("an $name episode's feed entry (#12325)", (kind: Kind) => {
  test("handed its post over is written at once, and posts only when the post is called - as it would have posted", async () => {
    const posted: Array<JSONObject> = [];
    const run: Run = stub(kind, {
      records: [],
      sender: async (data: JSONObject): Promise<void> => {
        posted.push(data);
      },
    });

    // As before: written and posted before it returns.
    await kind.writeEntry({});
    expect(run.events).toEqual(["entry", "post"]);

    // Handed over: written now, posted when called.
    let post: (() => Promise<void>) | null = null;
    await kind.writeEntry({
      postWorkspaceNotificationLater: (later: () => Promise<void>): void => {
        post = later;
      },
    });
    expect(run.events).toEqual(["entry", "post", "entry"]);
    expect(post).not.toBeNull();

    await post!();
    expect(run.events).toEqual(["entry", "post", "entry", "post"]);
    expect(posted[1]).toEqual(posted[0]);
  });

  test("handed over, a post that fails is logged and never thrown", async () => {
    stub(kind, {
      records: [],
      sender: (): Promise<void> => {
        return Promise.reject(new Error("Slack answered 500"));
      },
    });

    let post: (() => Promise<void>) | null = null;
    await kind.writeEntry({
      postWorkspaceNotificationLater: (later: () => Promise<void>): void => {
        post = later;
      },
    });

    await expect(post!()).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalledWith(
      "Error in sending notification to slack and teams",
      expect.anything(),
    );
  });
});
