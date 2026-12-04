/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../../Models/DatabaseModels/AlertEpisode";
import AlertGroupingRule from "../../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeRoleMember from "../../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentGroupingRule from "../../../../Models/DatabaseModels/IncidentGroupingRule";
import Team from "../../../../Models/DatabaseModels/Team";
import User from "../../../../Models/DatabaseModels/User";
import Queue, { QueueJob } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeLabelRuleEngineService from "../../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeOnCallRuleEngineService from "../../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOwnerRuleEngineService from "../../../../Server/Services/AlertEpisodeOwnerRuleEngineService";
import AlertEpisodePrivacyRuleEngineService from "../../../../Server/Services/AlertEpisodePrivacyRuleEngineService";
import AlertEpisodeService from "../../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertGroupingEngineService from "../../../../Server/Services/AlertGroupingEngineService";
import IncidentEpisodeFeedService from "../../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleEngineService from "../../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "../../../../Server/Services/IncidentEpisodePrivacyRuleEngineService";
import IncidentEpisodeRoleMemberService from "../../../../Server/Services/IncidentEpisodeRoleMemberService";
import IncidentEpisodeService from "../../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentGroupingEngineService from "../../../../Server/Services/IncidentGroupingEngineService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import EpisodeCreatedFollowUp from "../../../../Server/Utils/Episode/EpisodeCreatedFollowUp";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import GroupingRuleEpisodeOwners from "../../../../Server/Utils/Rules/GroupingRuleEpisodeOwners";
import OwnerRuleAssignment from "../../../../Server/Utils/Rules/OwnerRuleAssignment";
import ChannelMembersNotAddedNotice from "../../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { StartingStage } from "../../../../Utils/StartingStage";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * WHAT A GROUPING RULE GIVES THE EPISODE IT OPENS SURVIVES A SERVER THAT
 * STOPS RIGHT AFTER THE CREATE (#12693).
 *
 * A grouping rule gives the episode it opens more than its row holds: its
 * Episode Owners, told they were added, an incident rule's member role
 * assignments, and the "Episode Created by grouping rule" entry naming the
 * rule, its grouping key and how it groups. The engines added them once
 * the episode's create had returned. A server that stopped right then - a
 * deploy, an OOM - lost them for good: the episode's follow-up job
 * (RecordCreatedFollowUp, #12531) took over the episode's own steps, which
 * knew nothing of them, so it paged and opened its channels with none of
 * the rule's owners, and a notification rule asking who owns it never
 * matched.
 *
 * Here the real grouping engine opens the episode. Its create queues the
 * episode's follow-up job as the service's onCreateSuccess does, from the
 * create it is handed - and then the server stops: nothing after the insert
 * runs here, not the episode's first steps, not the engine's code after the
 * create. A worker runs the job on a real BullMQ queue once its lease runs
 * out, as the Workers feature set does (RecordCreatedFollowUpRun). What
 * the job's steps write is recorded at the services that write it.
 *
 * It needs Valkey, as RecordCreatedFollowUpValkey.test.ts does: CI's
 * test-setup.sh starts one on localhost:6310. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16323:6379 valkey/valkey:9.1-alpine
 *   RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16323 \
 *     npx jest Tests/Server/Utils/RecordCreatedFollowUp/GroupingRuleEpisodeHandedOverValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      ...(url.username ? { username: decodeURIComponent(url.username) } : {}),
      ...(url.password ? { password: decodeURIComponent(url.password) } : {}),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

const LEASE_MS: number = 1000;
const HEARTBEAT_MS: number = 200;

const saved: { leaseMs: number; heartbeatMs: number } = {
  leaseMs: RecordCreatedFollowUp.LEASE_MS,
  heartbeatMs: RecordCreatedFollowUp.HEARTBEAT_MS,
};

// The rule's Episode Owners: two people and a team.
const RULE_USER: string = "12693000-0000-4000-8000-0000000000b1";
const SECOND_RULE_USER: string = "12693000-0000-4000-8000-0000000000b2";
const RULE_TEAM: string = "12693000-0000-4000-8000-0000000000b3";
// An incident rule's member roles: one for a member, one for someone who has left.
const SCRIBE_ROLE: string = "12693000-0000-4000-8000-0000000000c1";
const COMMANDER_ROLE: string = "12693000-0000-4000-8000-0000000000c2";
const MEMBER: string = "12693000-0000-4000-8000-0000000000d1";
const DEPARTED: string = "12693000-0000-4000-8000-0000000000d2";

const RULE_NAME: string = "Payments storms";

let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let client: TestRedisClient;
let workers: Array<BullMQ.Worker> = [];
const projects: Array<ObjectID> = [];

// Whether the Valkey answered and the queue is up: what the teardown has to undo.
let isReady: boolean = false;

function startWorker(): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
    },
    { connection: connection(), concurrency: 1 },
  );
  workers.push(worker);
  return worker;
}

async function waitUntil(
  isDone: () => boolean | Promise<boolean>,
  timeoutMs: number,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!(await isDone()) && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

function project(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

function user(id: string): User {
  const item: User = new User();
  item._id = id;
  return item;
}

function team(id: string): Team {
  const item: Team = new Team();
  item._id = id;
  return item;
}

type Episode = IncidentEpisode | AlertEpisode;

interface EngineInternals {
  createNewEpisode: (
    record: Incident | Alert,
    rule: IncidentGroupingRule | AlertGroupingRule,
    groupingKey: string,
  ) => Promise<Episode | null>;
}

interface GroupingKind {
  name: string;
  recordType: CreatedRecordType;
  service: typeof IncidentEpisodeService | typeof AlertEpisodeService;
  engine: EngineInternals;
  newRecord: (projectId: ObjectID) => Incident | Alert;
  newRule: (projectId: ObjectID) => IncidentGroupingRule | AlertGroupingRule;
  privacyRules: unknown;
  ownerRules: unknown;
  labelRules: unknown;
  onCallRules: unknown;
  timeline: unknown;
  feedService: unknown;
  feedMethod: string;
  givesMemberRoles: boolean;
  createdEntryFeedInfo: string;
}

const KINDS: Array<GroupingKind> = [
  {
    name: "incident episode",
    recordType: CreatedRecordType.IncidentEpisode,
    service: IncidentEpisodeService,
    engine: IncidentGroupingEngineService as unknown as EngineInternals,
    newRecord: (projectId: ObjectID): Incident => {
      const incident: Incident = new Incident();
      incident.id = ObjectID.generate();
      incident.projectId = projectId;
      incident.title = "Checkout is failing";
      return incident;
    },
    newRule: (projectId: ObjectID): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule.id = ObjectID.generate();
      rule.projectId = projectId;
      rule.name = RULE_NAME;
      rule.episodeOwnerUsers = [user(RULE_USER), user(SECOND_RULE_USER)];
      rule.episodeOwnerTeams = [team(RULE_TEAM)];
      rule.episodeMemberRoleAssignments = [
        { userId: DEPARTED, incidentRoleId: COMMANDER_ROLE },
        { userId: MEMBER, incidentRoleId: SCRIBE_ROLE },
      ];
      return rule;
    },
    privacyRules: IncidentEpisodePrivacyRuleEngineService,
    ownerRules: IncidentEpisodeOwnerRuleEngineService,
    labelRules: IncidentEpisodeLabelRuleEngineService,
    onCallRules: IncidentEpisodeOnCallRuleEngineService,
    timeline: IncidentEpisodeStateTimelineService,
    feedService: IncidentEpisodeFeedService,
    feedMethod: "createIncidentEpisodeFeedItem",
    givesMemberRoles: true,
    createdEntryFeedInfo: `**Episode Created** by grouping rule **${RULE_NAME}**`,
  },
  {
    name: "alert episode",
    recordType: CreatedRecordType.AlertEpisode,
    service: AlertEpisodeService,
    engine: AlertGroupingEngineService as unknown as EngineInternals,
    newRecord: (projectId: ObjectID): Alert => {
      const alert: Alert = new Alert();
      alert.id = ObjectID.generate();
      alert.projectId = projectId;
      alert.title = "Checkout is failing";
      return alert;
    },
    newRule: (projectId: ObjectID): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule.id = ObjectID.generate();
      rule.projectId = projectId;
      rule.name = RULE_NAME;
      rule.episodeOwnerUsers = [user(RULE_USER), user(SECOND_RULE_USER)];
      rule.episodeOwnerTeams = [team(RULE_TEAM)];
      return rule;
    },
    privacyRules: AlertEpisodePrivacyRuleEngineService,
    ownerRules: AlertEpisodeOwnerRuleEngineService,
    labelRules: AlertEpisodeLabelRuleEngineService,
    onCallRules: AlertEpisodeOnCallRuleEngineService,
    timeline: AlertEpisodeStateTimelineService,
    feedService: AlertEpisodeFeedService,
    feedMethod: "createAlertEpisodeFeedItem",
    givesMemberRoles: false,
    createdEntryFeedInfo: `\u{1F514} **Episode Created** by grouping rule **${RULE_NAME}**`,
  },
];

beforeAll(async () => {
  /*
   * First, as it gives up at once: without a Valkey the suite fails now,
   * rather than BullMQ retrying until each hook times out.
   */
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `record-created-follow-up-${ObjectID.generate().toString()}`,
    { connection: connection(), skipVersionCheck: true },
  );
  await queue.waitUntilReady();
  isReady = true;
});

beforeEach(() => {
  RecordCreatedFollowUp.LEASE_MS = LEASE_MS;
  RecordCreatedFollowUp.HEARTBEAT_MS = HEARTBEAT_MS;

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);
  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close();
  }
  workers = [];

  jest.restoreAllMocks();
  RecordCreatedFollowUp.LEASE_MS = saved.leaseMs;
  RecordCreatedFollowUp.HEARTBEAT_MS = saved.heartbeatMs;

  if (!isReady) {
    return;
  }

  await queue.obliterate({ force: true });

  for (const projectId of projects.splice(0)) {
    await client.del(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );
  }
});

afterAll(async () => {
  if (isReady) {
    await queue.close();
  }

  if (client) {
    await client.quit();
  }
});

// Owners the job adds: who, and whether they are told.
interface OwnersAddedCall {
  userIds: Array<string>;
  teamIds: Array<string>;
  isOwnerNotified: boolean | undefined;
  props: DatabaseCommonInteractionProps;
}

describe.each(KINDS)(
  "what a grouping rule gives the $name it opens, when its server stops right after the create",
  (kind: GroupingKind) => {
    test("REGRESSION: the episode's follow-up job makes the rule's people and team owners - told - and adds the rule's member roles and its entry, before its rules and its pages", async () => {
      const projectId: ObjectID = project();
      const steps: Array<string> = [];
      const log: (name: string) => () => Promise<undefined> = (
        name: string,
      ): (() => Promise<undefined>) => {
        return async (): Promise<undefined> => {
          steps.push(name);
          return undefined;
        };
      };
      // Stands a step in, at the service its step calls.
      const standIn: (
        target: unknown,
        method: string,
        run: (...args: Array<never>) => Promise<unknown>,
      ) => void = (
        target: unknown,
        method: string,
        run: (...args: Array<never>) => Promise<unknown>,
      ): void => {
        jest
          .spyOn(target as Record<string, () => Promise<unknown>>, method)
          .mockImplementation(run as never);
      };

      // The rule's team is the project's.
      jest
        .spyOn(GroupingRuleEpisodeOwners, "getTeamIdsInProject")
        .mockImplementation(async (data: { teamIds: Array<string> }) => {
          return data.teamIds;
        });

      /*
       * The episode's create: written, and its follow-up job queued from
       * it as the service's onCreateSuccess queues it - then the server
       * stops. Nothing after the insert runs here: neither the episode's
       * first steps nor the engine's code after the create.
       */
      let created: {
        handle: RecordCreatedFollowUpHandle;
        episode: Episode;
      } | null = null;

      standIn(
        kind.service,
        "create",
        async (createBy: CreateBy<Episode>): Promise<never> => {
          const episodeId: ObjectID = ObjectID.generate();
          createBy.data.id = episodeId;

          created = {
            episode: createBy.data,
            handle: RecordCreatedFollowUp.begin({
              recordType: kind.recordType,
              recordId: episodeId,
              projectId: createBy.data.projectId!,
              context: EpisodeCreatedFollowUp.toJSON({
                startingStage: StartingStage.Open,
                feedStartsAt: new Date(),
                creatingUserId: undefined,
                memberIds: [],
                miscDataProps: createBy.miscDataProps,
                props: createBy.props,
              }),
            }),
          };

          return new Promise<never>(() => {
            // The server stopped.
          });
        },
      );

      // What the job's steps write, recorded at the services that write it.
      const ownersAdded: Array<OwnersAddedCall> = [];
      standIn(
        OwnerRuleAssignment,
        "addOwners",
        async (data: {
          userIds: Array<ObjectID | string>;
          teamIds: Array<ObjectID | string>;
          isOwnerNotified?: boolean | undefined;
          props: DatabaseCommonInteractionProps;
        }) => {
          steps.push("owners");
          ownersAdded.push({
            userIds: data.userIds.map(String),
            teamIds: data.teamIds.map(String),
            isOwnerNotified: data.isOwnerNotified,
            props: data.props,
          });
          return OwnerRuleAssignment.noOwnersAdded();
        },
      );

      const rolesGiven: Array<CreateBy<IncidentEpisodeRoleMember>> = [];
      standIn(
        TeamMemberService,
        "isUserMemberOfProject",
        async (data: { userId: ObjectID }) => {
          return data.userId.toString() === MEMBER;
        },
      );
      standIn(IncidentEpisodeRoleMemberService, "countBy", async () => {
        return new PositiveNumber(0);
      });
      standIn(
        IncidentEpisodeRoleMemberService,
        "create",
        async (createBy: CreateBy<IncidentEpisodeRoleMember>) => {
          steps.push("member role");
          rolesGiven.push(createBy);
          return createBy.data;
        },
      );

      const entries: Array<JSONObject> = [];
      standIn(kind.feedService, "countBy", async () => {
        return new PositiveNumber(entries.length);
      });
      standIn(kind.feedService, kind.feedMethod, async (item: JSONObject) => {
        steps.push("rule's entry");
        entries.push(item);
      });

      // The rule opens its episode, and its server stops.
      void kind.engine.createNewEpisode(
        kind.newRecord(projectId),
        kind.newRule(projectId),
        "default",
      );

      await waitUntil(() => {
        return created !== null;
      }, 5000);
      const { handle, episode } = created!;
      expect(await handle.isQueued()).toBe(true);

      // Nothing ran here after the insert: no owner, no role, no entry.
      expect(steps).toEqual([]);

      // The rest of the episode's steps, stood in.
      standIn(kind.service, "readCreatedEpisodeForFollowUp", async () => {
        return episode;
      });
      standIn(kind.service, "isEpisodeResolved", async () => {
        return false;
      });
      // Its first state is in: written with the episode.
      standIn(kind.timeline, "countBy", async () => {
        return new PositiveNumber(1);
      });
      standIn(kind.privacyRules, "applyRulesToEpisode", log("privacy"));
      standIn(kind.ownerRules, "applyRulesToEpisode", log("owner rules"));
      standIn(kind.labelRules, "applyRulesToEpisode", log("label rules"));
      standIn(kind.onCallRules, "applyRulesToEpisode", log("on-call rules"));
      standIn(
        kind.service,
        "executeEpisodeOnCallDutyPoliciesAsync",
        log("paging"),
      );
      standIn(
        kind.service,
        "handleEpisodeWorkspaceOperationsAsync",
        async (): Promise<Array<never>> => {
          steps.push("channels");
          return [];
        },
      );
      standIn(kind.service, "createEpisodeCreatedFeed", log("Episode Created"));
      standIn(ChannelMembersNotAddedNotice, "noteAll", log("note"));
      standIn(WorkspaceCreatedMessageFirst, "hold", async () => {});
      standIn(WorkspaceCreatedMessageFirst, "postHeld", log("held messages"));

      // The server stopped: its lease is no longer kept, and nothing is handed over.
      (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
      startWorker();

      await waitUntil(() => {
        return steps.includes("held messages");
      }, LEASE_MS + 5000);

      // The rule's people and team, told they were added: the people its episode is for.
      expect(ownersAdded).toEqual([
        {
          userIds: [RULE_USER, SECOND_RULE_USER],
          teamIds: [RULE_TEAM],
          isOwnerNotified: false,
          props: { isRoot: true },
        },
      ]);

      if (kind.givesMemberRoles) {
        // The member who left gets no role; the other is given, as root.
        expect(rolesGiven).toHaveLength(1);
        expect(rolesGiven[0]!.data.incidentEpisodeId!.toString()).toBe(
          episode.id!.toString(),
        );
        expect(rolesGiven[0]!.data.userId!.toString()).toBe(MEMBER);
        expect(rolesGiven[0]!.data.incidentRoleId!.toString()).toBe(
          SCRIBE_ROLE,
        );
        expect(rolesGiven[0]!.props).toEqual({ isRoot: true });
      } else {
        expect(rolesGiven).toEqual([]);
      }

      // The rule's entry, once: the rule, its key and how it groups.
      expect(entries).toHaveLength(1);
      expect(entries[0]!["feedInfoInMarkdown"]).toBe(kind.createdEntryFeedInfo);
      expect(String(entries[0]!["moreInformationInMarkdown"])).toContain(
        `**Rule:** ${RULE_NAME}`,
      );
      expect(String(entries[0]!["moreInformationInMarkdown"])).toContain(
        "**Grouping Key:**",
      );

      // In the episode's own order: its owners, then what the rule adds, before its owner rules and its pages.
      expect(steps.indexOf("owners")).toBeGreaterThan(-1);
      expect(steps.indexOf("rule's entry")).toBeGreaterThan(
        steps.indexOf("owners"),
      );
      expect(steps.indexOf("owner rules")).toBeGreaterThan(
        steps.indexOf("rule's entry"),
      );
      expect(steps.indexOf("paging")).toBeGreaterThan(
        steps.indexOf("owner rules"),
      );
      expect(steps.indexOf("channels")).toBeGreaterThan(
        steps.indexOf("paging"),
      );

      // Should the server come back to it, the job has taken over: it does nothing more.
      expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
    });
  },
);
