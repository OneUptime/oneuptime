import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import AlertEpisodeLabelRuleEngineService from "../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeOnCallRuleEngineService from "../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOwnerRuleEngineService from "../../../Server/Services/AlertEpisodeOwnerRuleEngineService";
import AlertEpisodePrivacyRuleEngineService from "../../../Server/Services/AlertEpisodePrivacyRuleEngineService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "../../../Server/Services/IncidentEpisodePrivacyRuleEngineService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import OnCallPageTiming from "../../../Server/Utils/OnCall/OnCallPageTiming";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import { PAGING_ATTEMPTS_HERE } from "../../../Server/Utils/RecordCreatedFollowUp/PagingRetriedHere";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import OwnerRuleAssignment from "../../../Server/Utils/Rules/OwnerRuleAssignment";
import HandedOverOwners from "../../../Server/Utils/RecordCreatedFollowUp/HandedOverOwners";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeAdditions,
} from "../../../Server/Utils/Episode/GroupingRuleEpisodeAdditions";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import { WorkspaceRecord } from "../../../Server/Utils/Workspace/WorkspaceRecordPeople";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import { StartingStage } from "../../../Utils/StartingStage";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT OR ALERT EPISODE'S STEPS, SPLIT WITH ITS FOLLOW-UP JOB
 * (RecordCreatedFollowUp, #12531).
 *
 * Its first steps - privacy, its first state, the entry naming the records
 * it was created with, its owners, its rules and its pages - run where it
 * was made, at once, as they always did, each told to its job once done.
 * The rest - its channels, "Episode Created" and what waited for it - is
 * handed to its job, which a worker runs a bounded number at a time. Should
 * that server stop before handing the rest over, the job takes over every
 * step not done once its lease runs out, and nothing it does is done twice.
 *
 * Before #12531 the whole chain was an in-process promise, with nothing
 * persisted: a restart right after an episode's create lost its pages, its
 * owners, its channels and its "Episode Created" message.
 *
 * Each service's real hook and job methods are driven here with their steps
 * stood in, every step logged in the order it ran.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000101",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000102",
);
const MEMBER_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000103",
);
const MEMBER_GONE_ID: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000104",
);
const CREATOR: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000105");
const OWNER_USER: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000106",
);
const OWNER_TEAM: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000107",
);
const STATE_ID: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000108");
const FEED_STARTS_AT: Date = new Date("2026-12-04T09:30:00.000Z");

// A policy an on-call rule holds until working hours, and one it pages as observers.
const HELD_POLICY: string = "13595000-0000-4000-8000-000000000109";
const OBSERVER_POLICY: string = "13595000-0000-4000-8000-00000000010a";
const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-04T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

// What its on-call rules page: the held policy, and the observers.
function rulesPaging(): OnCallRulesPaging {
  return {
    addedPolicyIds: [HELD_POLICY],
    observerPolicyIds: [OBSERVER_POLICY],
    holds: new Map<string, OnCallRulePagingHold>([[HELD_POLICY, HOLD]]),
  };
}

// The same, as the hand-over carries it to the job (#13595).
const RULES_PAGING_LEFT: JSONObject = {
  addedPolicyIds: [HELD_POLICY],
  observerPolicyIds: [OBSERVER_POLICY],
  holds: {
    [HELD_POLICY]: {
      pagingStartsAt: "2026-12-04T09:00:00.000Z",
      waitingStatusMessage: HOLD.waitingStatusMessage,
    },
  },
};

type Episode = IncidentEpisode | AlertEpisode;
type HookFunction = (...args: Array<unknown>) => Promise<unknown>;
type Spy = SpyInstance<(...args: Array<unknown>) => Promise<unknown>>;

interface JobRun {
  episodeId: ObjectID;
  context: JSONObject;
  isTakeOver: boolean;
  steps: CreatedFollowUpSteps;
}

interface EpisodeKind {
  name: string;
  service: unknown;
  recordType: CreatedRecordType;
  record: (episodeId: ObjectID) => WorkspaceRecord;
  episode: () => Episode;
  carryForward: (startingStage: StartingStage) => JSONObject;
  privacyRules: unknown;
  ownerRules: unknown;
  labelRules: unknown;
  onCallRules: unknown;
  members: unknown;
  addsMembers: string;
  namesMembers: string;
  member: (recordId: ObjectID) => IncidentEpisodeMember | AlertEpisodeMember;
  memberColumn: string;
  timeline: unknown;
  ownersEventType: NotificationRuleEventType;
  runJob: (run: JobRun) => Promise<void>;
  // What adds a grouping rule's additions to it (GroupingRuleEpisodeAdditions).
  appliesRuleAdditions: string;
  // An incident rule gives member roles; an alert rule has none.
  givesMemberRoles: boolean;
}

const KINDS: Array<EpisodeKind> = [
  {
    name: "incident episode",
    service: IncidentEpisodeService,
    recordType: CreatedRecordType.IncidentEpisode,
    record: (episodeId: ObjectID): WorkspaceRecord => {
      return { incidentEpisodeId: episodeId };
    },
    episode: (): Episode => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode.id = EPISODE_ID;
      episode.projectId = PROJECT_ID;
      episode.currentIncidentStateId = STATE_ID;
      episode.createdAt = FEED_STARTS_AT;
      episode.episodeNumber = 12;
      return episode;
    },
    carryForward: (startingStage: StartingStage): JSONObject => {
      return {
        startingStage: startingStage,
        incidentIdsToAdd: [MEMBER_ID],
        feedStartsAt: FEED_STARTS_AT,
      };
    },
    privacyRules: IncidentEpisodePrivacyRuleEngineService,
    ownerRules: IncidentEpisodeOwnerRuleEngineService,
    labelRules: IncidentEpisodeLabelRuleEngineService,
    onCallRules: IncidentEpisodeOnCallRuleEngineService,
    members: IncidentEpisodeMemberService,
    addsMembers: "addIncidentsToNewEpisode",
    namesMembers: "createIncidentsAddedFeedItem",
    member: (recordId: ObjectID): IncidentEpisodeMember => {
      const member: IncidentEpisodeMember = new IncidentEpisodeMember();
      member.incidentId = recordId;
      return member;
    },
    memberColumn: "incidentId",
    timeline: IncidentEpisodeStateTimelineService,
    ownersEventType: NotificationRuleEventType.IncidentEpisode,
    runJob: (run: JobRun): Promise<void> => {
      return IncidentEpisodeService.runCreatedFollowUpJob({
        incidentEpisodeId: run.episodeId,
        context: run.context,
        isTakeOver: run.isTakeOver,
        steps: run.steps,
      });
    },
    appliesRuleAdditions: "applyToIncidentEpisode",
    givesMemberRoles: true,
  },
  {
    name: "alert episode",
    service: AlertEpisodeService,
    recordType: CreatedRecordType.AlertEpisode,
    record: (episodeId: ObjectID): WorkspaceRecord => {
      return { alertEpisodeId: episodeId };
    },
    episode: (): Episode => {
      const episode: AlertEpisode = new AlertEpisode();
      episode.id = EPISODE_ID;
      episode.projectId = PROJECT_ID;
      episode.currentAlertStateId = STATE_ID;
      episode.createdAt = FEED_STARTS_AT;
      episode.episodeNumber = 12;
      return episode;
    },
    carryForward: (startingStage: StartingStage): JSONObject => {
      return {
        startingStage: startingStage,
        alertIdsToAdd: [MEMBER_ID],
        feedStartsAt: FEED_STARTS_AT,
      };
    },
    privacyRules: AlertEpisodePrivacyRuleEngineService,
    ownerRules: AlertEpisodeOwnerRuleEngineService,
    labelRules: AlertEpisodeLabelRuleEngineService,
    onCallRules: AlertEpisodeOnCallRuleEngineService,
    members: AlertEpisodeMemberService,
    addsMembers: "addAlertsToNewEpisode",
    namesMembers: "createAlertsAddedFeedItem",
    member: (recordId: ObjectID): AlertEpisodeMember => {
      const member: AlertEpisodeMember = new AlertEpisodeMember();
      member.alertId = recordId;
      return member;
    },
    memberColumn: "alertId",
    timeline: AlertEpisodeStateTimelineService,
    ownersEventType: NotificationRuleEventType.AlertEpisode,
    runJob: (run: JobRun): Promise<void> => {
      return AlertEpisodeService.runCreatedFollowUpJob({
        alertEpisodeId: run.episodeId,
        context: run.context,
        isTakeOver: run.isTakeOver,
        steps: run.steps,
      });
    },
    appliesRuleAdditions: "applyToAlertEpisode",
    givesMemberRoles: false,
  },
];

// Every stood-in step, in the order they ran.
let steps: Array<string> = [];
let record: WorkspaceRecord = {};
// The records whose held messages were handed over to the job.
let handedOverHolds: Array<WorkspaceRecord> = [];

function hookOf(service: unknown, name: string): HookFunction {
  const hooks: Record<string, HookFunction> = service as Record<
    string,
    HookFunction
  >;
  return hooks[name]!.bind(service);
}

// Stands a step in: it is logged, answers `result`, and may fail.
function step(
  target: unknown,
  method: string,
  name: string,
  options?: { result?: unknown; fail?: boolean },
): Spy {
  return jest
    .spyOn(
      target as Record<string, (...args: Array<unknown>) => Promise<unknown>>,
      method,
    )
    .mockImplementation((async (): Promise<unknown> => {
      steps.push(name);

      if (options?.fail) {
        throw new Error(`${name} failed`);
      }

      return options?.result;
    }) as never);
}

// Until the step has run, or two seconds have gone.
async function until(name: string): Promise<void> {
  const deadline: number = Date.now() + 2000;

  while (!steps.includes(name) && Date.now() < deadline) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 5);
    });
  }
}

// A few turns of the event loop: whatever would still run, has.
async function turns(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 50);
  });
}

interface Queued {
  handOver: ReturnType<typeof jest.fn>;
  // What the create told the job of its first steps, call by call.
  told: Array<CreatedFollowUpProgress>;
  // The first steps the create left to the job, with what each needs (#13595).
  left: JSONObject;
  // The context the create queued its job with, as Valkey hands it back.
  context: () => JSONObject;
  begin: SpyInstance<typeof RecordCreatedFollowUp.begin>;
}

// The create queues its job, which answers the hand-over with `result`.
function queued(result: HandOverResult): Queued {
  const told: Array<CreatedFollowUpProgress> = [];
  const left: JSONObject = {};

  const handOver: ReturnType<typeof jest.fn> = jest.fn(
    async (): Promise<HandOverResult> => {
      steps.push(`handed over: ${result}`);
      return result;
    },
  );

  const begin: SpyInstance<typeof RecordCreatedFollowUp.begin> = jest
    .spyOn(RecordCreatedFollowUp, "begin")
    .mockReturnValue({
      handOver: handOver,
      isQueued: async (): Promise<boolean> => {
        return result !== HandOverResult.RunHere;
      },
      saveFirstStepsProgress: async (
        progress: CreatedFollowUpProgress,
      ): Promise<void> => {
        told.push(JSON.parse(JSON.stringify(progress)));
      },
      leaveToJob: (name: string, values: JSONObject = {}): void => {
        steps.push(`left to its job: ${name}`);
        left[name] = JSON.parse(JSON.stringify(values));
      },
    } as unknown as RecordCreatedFollowUpHandle);

  return {
    handOver,
    told,
    left,
    begin,
    context: (): JSONObject => {
      return JSON.parse(
        JSON.stringify(
          (begin.mock.calls[0]![0] as { context: JSONObject }).context,
        ),
      ) as JSONObject;
    },
  };
}

// The progress the job keeps between its runs.
function jobSteps(progress?: CreatedFollowUpProgress): {
  steps: CreatedFollowUpSteps;
  saved: Array<CreatedFollowUpProgress>;
} {
  const saved: Array<CreatedFollowUpProgress> = [];
  return {
    saved,
    steps: new CreatedFollowUpSteps({
      progress: progress,
      save: async (next: CreatedFollowUpProgress): Promise<void> => {
        saved.push(next);
      },
    }),
  };
}

/*
 * What every test stands in: the held messages let go, logged - or handed
 * over to the job, which keeps them held here: these tests have no Valkey
 * to keep them in.
 */
function standInAlways(): void {
  const postHeld: (released: WorkspaceRecord) => Promise<void> =
    WorkspaceCreatedMessageFirst.postHeld.bind(WorkspaceCreatedMessageFirst);
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
    .mockImplementation(async (released: WorkspaceRecord): Promise<void> => {
      steps.push("held messages");
      await postHeld(released);
    });

  jest
    .spyOn(WorkspaceCreatedMessageFirst, "handOver")
    .mockImplementation(async (handed: WorkspaceRecord): Promise<void> => {
      steps.push("held messages handed over");
      handedOverHolds.push(handed);
    });
}

beforeEach(() => {
  steps = [];
  record = {};
  handedOverHolds = [];
  standInAlways();
});

afterEach(async () => {
  await WorkspaceCreatedMessageFirst.postHeld(record);
  jest.restoreAllMocks();
});

describe.each(KINDS)("a new $name's steps", (kind: EpisodeKind) => {
  let paging: Spy;
  let ownersPicked: Spy;
  let ruleAdditionsApplied: Spy;
  let membersNamed: Spy;
  let episodeCreated: Spy;
  let firstStates: number = 0;
  let membersIn: Array<ObjectID> = [];

  // Its first steps, where it was made or taken over by its job.
  function standInFirstSteps(): void {
    step(kind.privacyRules, "applyRulesToEpisode", "privacy");
    step(kind.service, "changeEpisodeState", "first state");
    step(kind.members, kind.addsMembers, "members joined", {
      result: [MEMBER_ID],
    });
    membersNamed = step(kind.members, kind.namesMembers, "members named");
    ownersPicked = step(
      OwnerRuleAssignment,
      "addOwnersPickedOnCreate",
      "owners picked",
    );
    ruleAdditionsApplied = step(
      GroupingRuleEpisodeAdditionsUtil,
      kind.appliesRuleAdditions,
      "rule additions",
    );
    step(kind.ownerRules, "applyRulesToEpisode", "owner rules");
    step(kind.labelRules, "applyRulesToEpisode", "label rules");
    step(kind.onCallRules, "applyRulesToEpisode", "on-call rules");
    paging = step(
      kind.service,
      "executeEpisodeOnCallDutyPoliciesAsync",
      "paging",
    );
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );
  }

  // Its rest, as the job (or this server, without one) runs it.
  function standInRest(): void {
    step(kind.service, "handleEpisodeWorkspaceOperationsAsync", "channels", {
      result: [],
    });
    episodeCreated = step(
      kind.service,
      "createEpisodeCreatedFeed",
      "Episode Created",
    );
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
  }

  // What the job reads, and what a take-over asks of what was done.
  function standInJobReads(): void {
    firstStates = 0;
    membersIn = [MEMBER_ID];

    jest
      .spyOn(
        kind.service as {
          readCreatedEpisodeForFollowUp: () => Promise<Episode | null>;
        },
        "readCreatedEpisodeForFollowUp",
      )
      .mockResolvedValue(kind.episode());
    // Not resolved by the time its job runs, unless a test says so.
    jest
      .spyOn(
        kind.service as { isEpisodeResolved: () => Promise<boolean> },
        "isEpisodeResolved",
      )
      .mockResolvedValue(false);
    jest
      .spyOn(
        kind.timeline as { countBy: () => Promise<PositiveNumber> },
        "countBy",
      )
      .mockImplementation(async (): Promise<PositiveNumber> => {
        return new PositiveNumber(firstStates);
      });
    jest
      .spyOn(
        kind.members as { findBy: () => Promise<Array<unknown>> },
        "findBy",
      )
      .mockImplementation(async (): Promise<Array<unknown>> => {
        return membersIn.map(kind.member);
      });
  }

  function onCreate(
    startingStage: StartingStage = StartingStage.Open,
  ): OnCreate<Episode> {
    return {
      createBy: {
        data: kind.episode(),
        props: { userId: CREATOR },
        miscDataProps: {
          ownerUsers: [OWNER_USER],
          ownerTeams: [OWNER_TEAM],
        },
      },
      carryForward: kind.carryForward(startingStage),
    };
  }

  async function create(
    hookInput: OnCreate<Episode> = onCreate(),
  ): Promise<void> {
    record = kind.record(EPISODE_ID);
    await hookOf(kind.service, "onCreateSuccess")(hookInput, kind.episode());
  }

  test("the create queues its job, named for it, before any step - with what the job needs of the create", async () => {
    standInFirstSteps();
    standInRest();
    const job: Queued = queued(HandOverResult.Job);

    await create();
    await until("held messages handed over");

    expect(job.begin).toHaveBeenCalledTimes(1);
    const queuedWith: {
      recordType: CreatedRecordType;
      recordId: ObjectID;
      projectId: ObjectID;
    } = job.begin.mock.calls[0]![0];
    expect(queuedWith.recordType).toBe(kind.recordType);
    expect(queuedWith.recordId.toString()).toBe(EPISODE_ID.toString());
    expect(queuedWith.projectId.toString()).toBe(PROJECT_ID.toString());

    expect(job.context()).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT.toISOString(),
      creatingUserId: CREATOR.toString(),
      memberIds: [MEMBER_ID.toString()],
      ownerUserIds: [OWNER_USER.toString()],
      ownerTeamIds: [OWNER_TEAM.toString()],
    });

    // Queued before its first steps: before its privacy, and its pages.
    expect(job.begin.mock.invocationCallOrder[0]!).toBeLessThan(
      (
        jest.mocked(
          (kind.privacyRules as { applyRulesToEpisode: () => unknown })
            .applyRulesToEpisode,
        ) as unknown as Spy
      ).mock.invocationCallOrder[0]!,
    );
    expect(job.begin.mock.invocationCallOrder[0]!).toBeLessThan(
      paging.mock.invocationCallOrder[0]!,
    );
  });

  test("REGRESSION: with a job, the server that made it runs its first steps, then hands the rest over - no channel or Episode Created runs here", async () => {
    standInFirstSteps();
    standInRest();
    queued(HandOverResult.Job);

    await create();
    await until("held messages handed over");
    await turns();

    expect(
      steps.filter((name: string): boolean => {
        return name !== "members joined";
      }),
    ).toEqual([
      "privacy",
      "first state",
      "members named",
      "owners picked",
      "owner rules",
      "label rules",
      "on-call rules",
      "paging",
      "owners waited for",
      "handed over: Job",
      /*
       * What waited for Episode Created waits for the job to post it,
       * where the job's server can let it go.
       */
      "held messages handed over",
    ]);

    expect(handedOverHolds).toEqual([kind.record(EPISODE_ID)]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(true);
  });

  test("REGRESSION: each first step done here is told to its job, so a job that takes over from this server does none of them again", async () => {
    standInFirstSteps();
    standInRest();
    const job: Queued = queued(HandOverResult.Job);

    await create();
    await until("held messages handed over");

    expect(job.told[job.told.length - 1]!.done).toEqual([
      "privacy",
      "first state",
      "members added",
      "owners",
      "owner rules",
      "label rules",
      "paging",
    ]);

    // A job taking over from there runs none of them: only the rest.
    standInJobReads();
    steps = [];

    await kind.runJob({
      episodeId: EPISODE_ID,
      context: job.context(),
      isTakeOver: true,
      steps: jobSteps(job.told[job.told.length - 1]).steps,
    });

    expect(steps).toEqual([
      "channels",
      "Episode Created",
      "note",
      "held messages",
    ]);
  });

  test("the entry naming the records it was created with names those that joined it, as added by whoever created it", async () => {
    standInFirstSteps();
    standInRest();
    queued(HandOverResult.Job);

    await create();
    await until("held messages handed over");

    const named: {
      projectId: ObjectID;
      incidentIds?: Array<ObjectID>;
      alertIds?: Array<ObjectID>;
      addedByUserId: ObjectID;
    } = membersNamed.mock.calls[0]![0] as never;
    expect((named.incidentIds || named.alertIds || []).map(String)).toEqual([
      MEMBER_ID.toString(),
    ]);
    expect(named.addedByUserId.toString()).toBe(CREATOR.toString());
  });

  test("a job that took over already runs every step itself: nothing of the rest runs here", async () => {
    standInFirstSteps();
    standInRest();
    queued(HandOverResult.TakenOver);

    await create();
    await until("held messages handed over");
    await turns();

    expect(steps).toContain("handed over: TakenOver");
    for (const rest of ["channels", "Episode Created", "held messages"]) {
      expect(steps).not.toContain(rest);
    }
    // The job lets them go, wherever it runs.
    expect(handedOverHolds).toEqual([kind.record(EPISODE_ID)]);
  });

  test("without a job, every step runs here, in the order it always did", async () => {
    standInFirstSteps();
    standInRest();
    queued(HandOverResult.RunHere);

    await create();
    await until("held messages");
    await turns();

    expect(steps.slice(steps.indexOf("owners waited for"))).toEqual([
      "owners waited for",
      "handed over: RunHere",
      "channels",
      "Episode Created",
      "note",
      "held messages",
    ]);
    expect(episodeCreated.mock.calls[0]![1]).toEqual(FEED_STARTS_AT);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
  });

  test("created resolved, without a job, it opens no channel - and still posts Episode Created", async () => {
    standInFirstSteps();
    standInRest();
    queued(HandOverResult.RunHere);

    await create(onCreate(StartingStage.Resolved));
    await until("held messages");

    expect(steps).not.toContain("channels");
    expect(steps).toContain("Episode Created");
  });

  test("a first step that stops the chain short hands the rest to the job, which posts what waited: nothing is let go here", async () => {
    standInFirstSteps();
    standInRest();
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
      { fail: true },
    );
    const job: Queued = queued(HandOverResult.Job);

    await create();
    await until("held messages handed over");
    await turns();

    expect(job.handOver).toHaveBeenCalledTimes(1);
    expect(steps).not.toContain("held messages");
    expect(steps).not.toContain("channels");
    expect(handedOverHolds).toEqual([kind.record(EPISODE_ID)]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(true);
  });

  test("a first step that stops the chain short, without a job, lets go of what waited here", async () => {
    standInFirstSteps();
    standInRest();
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
      { fail: true },
    );
    queued(HandOverResult.RunHere);

    await create();
    await until("held messages");
    await turns();

    expect(steps).toContain("held messages");
    expect(steps).not.toContain("Episode Created");
    expect(handedOverHolds).toEqual([]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
  });

  /*
   * A PAGING STEP THAT FAILS WHERE IT WAS MADE (#13595): a feed entry its
   * pages must leave that could not be written, say. It was only logged:
   * told done to the job, which ran the rest and never ran it again. It is
   * left to the job now - not done, with what its on-call rules paged - and
   * the job runs it again before the rest.
   */
  describe("a paging step that fails where it was made (#13595)", () => {
    function pagingFails(): void {
      paging.mockImplementation((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);
    }

    // Its on-call rules hold a policy until working hours, and page observers.
    function rulesPageAndHold(): void {
      jest
        .spyOn(
          kind.onCallRules as {
            applyRulesToEpisode: () => Promise<OnCallRulesPaging>;
          },
          "applyRulesToEpisode",
        )
        .mockImplementation(async (): Promise<OnCallRulesPaging> => {
          steps.push("on-call rules");
          return rulesPaging();
        });
    }

    // The steps of its job, handed the paging step the create left it.
    function jobStepsLeft(
      options: {
        progress?: CreatedFollowUpProgress | undefined;
        saved?: Array<CreatedFollowUpProgress>;
        isFinalAttempt?: boolean;
      } = {},
    ): CreatedFollowUpSteps {
      return new CreatedFollowUpSteps({
        progress: options.progress,
        save: async (next: CreatedFollowUpProgress): Promise<void> => {
          options.saved?.push(next);
        },
        left: { paging: RULES_PAGING_LEFT },
        isFinalAttempt: options.isFinalAttempt,
      });
    }

    async function contextOfACreate(): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create();
      await until("held messages handed over");

      return job.context();
    }

    test("REGRESSION: it is not done, nor told done: it is left to its job, with what the on-call rules paged, and the rest is handed over as ever", async () => {
      standInFirstSteps();
      standInRest();
      rulesPageAndHold();
      pagingFails();
      const job: Queued = queued(HandOverResult.Job);

      await create();
      await until("held messages handed over");
      await turns();

      expect(
        steps.filter((name: string): boolean => {
          return name !== "members joined";
        }),
      ).toEqual([
        "privacy",
        "first state",
        "members named",
        "owners picked",
        "owner rules",
        "label rules",
        "on-call rules",
        "paging",
        "left to its job: paging",
        "owners waited for",
        "handed over: Job",
        "held messages handed over",
      ]);
      expect(job.left).toEqual({ paging: RULES_PAGING_LEFT });
      expect(job.told[job.told.length - 1]!.done).not.toContain("paging");
    });

    test("REGRESSION: its job runs it first - with what the on-call rules paged where it was made, at the stage it was made at - then the rest, and none of the other first steps", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft(),
      });

      expect(steps).toEqual([
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);

      const [episode, stage, pagedWith] = paging.mock.calls[
        paging.mock.calls.length - 1
      ]! as [Episode, StartingStage, OnCallRulesPaging];
      expect(episode.id?.toString()).toBe(EPISODE_ID.toString());
      expect(stage).toBe(StartingStage.Open);
      expect(pagedWith).toEqual(rulesPaging());
    });

    test("REGRESSION: a run of its job whose paging step fails again throws: the next run starts there, and the rest follows once", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      steps = [];
      const saved: Array<CreatedFollowUpProgress> = [];
      paging.mockImplementationOnce((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);

      await expect(
        kind.runJob({
          episodeId: EPISODE_ID,
          context: context,
          isTakeOver: false,
          steps: jobStepsLeft({ saved: saved, isFinalAttempt: false }),
        }),
      ).rejects.toThrow("The database is gone");

      expect(steps).toEqual(["paging"]);
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ progress: saved[saved.length - 1] }),
      });

      expect(steps).toEqual([
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
    });

    test("REGRESSION: on its job's last attempt, a paging step that fails again is given up on: the rest goes on without it", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      pagingFails();
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ isFinalAttempt: true }),
      });

      expect(steps).toEqual([
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
    });

    // The paging step fails `times` times, then pages.
    function pagingFailsTimes(times: number): void {
      let failed: number = 0;
      paging.mockImplementation((async (): Promise<void> => {
        steps.push("paging");

        if (failed < times) {
          failed++;
          throw new Error("The database is gone");
        }
      }) as never);
    }

    test("REGRESSION: without a job, a paging step that fails is run again here, before the rest, with what the on-call rules paged", async () => {
      standInFirstSteps();
      standInRest();
      rulesPageAndHold();
      pagingFailsTimes(1);
      queued(HandOverResult.RunHere);

      await create();
      await until("held messages");
      await turns();

      expect(steps.slice(steps.indexOf("paging"))).toEqual([
        "paging",
        "left to its job: paging",
        "owners waited for",
        "handed over: RunHere",
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
      expect((paging.mock.calls[1] as Array<unknown>)[2]).toEqual(
        expect.objectContaining({
          addedPolicyIds: [HELD_POLICY],
          observerPolicyIds: [OBSERVER_POLICY],
        }),
      );
    });

    test("without a job, a paging step that fails every time is run a bounded number of times, and the rest goes on without it", async () => {
      standInFirstSteps();
      standInRest();
      pagingFailsTimes(Number.POSITIVE_INFINITY);
      queued(HandOverResult.RunHere);

      await create();
      await until("held messages");
      await turns();

      expect(
        steps.filter((name: string): boolean => {
          return name === "paging";
        }),
      ).toHaveLength(PAGING_ATTEMPTS_HERE);
      expect(steps.slice(-4)).toEqual([
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
    });
  });

  describe("its job", () => {
    async function contextOfACreate(
      startingStage: StartingStage = StartingStage.Open,
    ): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create(onCreate(startingStage));
      await until("held messages handed over");

      return job.context();
    }

    test("runs the rest in the order it always ran", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      expect(steps).toEqual([
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
      expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
    });

    test("Episode Created is filed when its feed started, whenever the job runs", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      const [episode, postedAt] = episodeCreated.mock.calls[0]! as [
        Episode,
        Date,
      ];
      expect(episode.id?.toString()).toBe(EPISODE_ID.toString());
      expect(postedAt).toEqual(FEED_STARTS_AT);
    });

    test("REGRESSION: run once the episode was resolved - behind a storm's jobs - it opens no channel for it, which its resolve could not have archived, and still posts Episode Created and what waited", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      jest
        .spyOn(
          kind.service as { isEpisodeResolved: () => Promise<boolean> },
          "isEpisodeResolved",
        )
        .mockResolvedValue(true);
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      expect(steps).toEqual(["Episode Created", "note", "held messages"]);
    });

    test("REGRESSION: run again after a step it did, it does not do it again - no second channel or Episode Created", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      steps = [];

      const first: ReturnType<typeof jobSteps> = jobSteps();
      jest
        .spyOn(ChannelMembersNotAddedNotice, "noteAll")
        .mockImplementationOnce(async (): Promise<never> => {
          steps.push("note");
          throw new Error("The worker stopped");
        });

      await expect(
        kind.runJob({
          episodeId: EPISODE_ID,
          context: context,
          isTakeOver: false,
          steps: first.steps,
        }),
      ).rejects.toThrow("The worker stopped");

      expect(steps).toEqual(["channels", "Episode Created", "note"]);
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps(first.saved[first.saved.length - 1]).steps,
      });

      expect(steps).toEqual(["note", "held messages"]);
    });

    test("an episode gone since has nothing left to do", async () => {
      const context: JSONObject = await contextOfACreate();
      standInJobReads();
      jest
        .spyOn(
          kind.service as {
            readCreatedEpisodeForFollowUp: () => Promise<Episode | null>;
          },
          "readCreatedEpisodeForFollowUp",
        )
        .mockResolvedValue(null);
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: true,
        steps: jobSteps().steps,
      });

      expect(steps).toEqual([]);
    });

    test("an episode that cannot be read is tried again later: the job throws", async () => {
      const context: JSONObject = await contextOfACreate();
      jest
        .spyOn(
          kind.service as {
            readCreatedEpisodeForFollowUp: () => Promise<Episode | null>;
          },
          "readCreatedEpisodeForFollowUp",
        )
        .mockRejectedValue(new Error("The database is gone"));

      await expect(
        kind.runJob({
          episodeId: EPISODE_ID,
          context: context,
          isTakeOver: false,
          steps: jobSteps().steps,
        }),
      ).rejects.toThrow("The database is gone");
    });
  });

  describe("its job taking over from a server that stopped (AC1)", () => {
    /*
     * The context the create queued: the server then stopped before any
     * first step was done - none was told to the job.
     */
    async function contextOf(
      startingStage: StartingStage = StartingStage.Open,
    ): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create(onCreate(startingStage));
      await until("held messages handed over");

      const context: JSONObject = job.context();
      jest.restoreAllMocks();
      standInAlways();
      standInFirstSteps();
      standInRest();
      standInJobReads();
      steps = [];
      return context;
    }

    function takeOver(
      context: JSONObject,
      progress?: CreatedFollowUpProgress,
    ): {
      running: Promise<void>;
      saved: Array<CreatedFollowUpProgress>;
    } {
      const job: ReturnType<typeof jobSteps> = jobSteps(progress);
      return {
        saved: job.saved,
        running: kind.runJob({
          episodeId: EPISODE_ID,
          context: context,
          isTakeOver: true,
          steps: job.steps,
        }),
      };
    }

    test("REGRESSION: an episode whose server stopped right after its create still gets its rules, owners, pages, channels and Episode Created - every step, in order", async () => {
      const context: JSONObject = await contextOf();

      await takeOver(context).running;

      expect(steps).toEqual([
        "privacy",
        "first state",
        "members named",
        "owners picked",
        "owner rules",
        "label rules",
        "on-call rules",
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
      expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
    });

    test("its pages are timed from when it was made, and handed the stage it was made at", async () => {
      const context: JSONObject = await contextOf();
      // runAsRecordIsCreated is generic: spied on, its T is unknown.
      const timing: SpyInstance<
        (
          data: { recordCreatedAt?: string | Date | undefined },
          fanOut: () => Promise<unknown>,
        ) => Promise<unknown>
      > = jest.spyOn(OnCallPageTiming, "runAsRecordIsCreated");

      await takeOver(context).running;

      expect(timing.mock.calls[0]![0]).toEqual({
        recordCreatedAt: FEED_STARTS_AT,
      });
      expect(paging.mock.calls[0]![1]).toBe(StartingStage.Open);
    });

    test("the owners picked on its form are added for it, as OneUptime - whether its creator could add them was asked before it was saved", async () => {
      const context: JSONObject = await contextOf();

      await takeOver(context).running;

      const added: {
        resourceId: ObjectID;
        projectId: ObjectID;
        miscDataProps: {
          ownerUsers: Array<ObjectID>;
          ownerTeams: Array<ObjectID>;
        };
        props: unknown;
      } = ownersPicked.mock.calls[0]![0] as never;
      expect(added.resourceId.toString()).toBe(EPISODE_ID.toString());
      expect(added.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(added.miscDataProps.ownerUsers.map(String)).toEqual([
        OWNER_USER.toString(),
      ]);
      expect(added.miscDataProps.ownerTeams.map(String)).toEqual([
        OWNER_TEAM.toString(),
      ]);
      expect(added.props).toEqual({ isRoot: true });
    });

    test("the entry naming the records it was created with names those of them that are in it, as added by whoever created it", async () => {
      const context: JSONObject = await contextOf();
      // One of them never made it in: the server stopped while adding them.
      context["memberIds"] = [MEMBER_ID.toString(), MEMBER_GONE_ID.toString()];
      membersIn = [MEMBER_ID];

      await takeOver(context).running;

      const findBy: SpyInstance<(...args: Array<unknown>) => unknown> =
        jest.mocked(
          (kind.members as { findBy: () => unknown }).findBy,
        ) as unknown as SpyInstance<(...args: Array<unknown>) => unknown>;
      const asked: { query: Record<string, unknown> } = findBy.mock
        .calls[0]![0] as never;
      expect(
        String(
          asked.query["incidentEpisodeId"] || asked.query["alertEpisodeId"],
        ),
      ).toBe(EPISODE_ID.toString());
      expect(asked.query[kind.memberColumn]).toBeDefined();

      const named: {
        incidentIds?: Array<ObjectID>;
        alertIds?: Array<ObjectID>;
        addedByUserId: ObjectID;
      } = membersNamed.mock.calls[0]![0] as never;
      expect((named.incidentIds || named.alertIds || []).map(String)).toEqual([
        MEMBER_ID.toString(),
      ]);
      expect(named.addedByUserId.toString()).toBe(CREATOR.toString());
    });

    test("an episode created with no records names none, and reads no members", async () => {
      const context: JSONObject = await contextOf();
      context["memberIds"] = [];

      await takeOver(context).running;

      expect(steps).not.toContain("members named");
      expect(
        jest.mocked((kind.members as { findBy: () => unknown }).findBy),
      ).not.toHaveBeenCalled();
    });

    test("what its server did already is not done again: its first state", async () => {
      const context: JSONObject = await contextOf();
      firstStates = 1;

      await takeOver(context).running;

      expect(steps).not.toContain("first state");
      expect(steps).toContain("paging");
    });

    test("REGRESSION: a paging step that fails is not done - the job throws, and its next run starts at the pages, nothing before them again", async () => {
      const context: JSONObject = await contextOf();
      step(kind.service, "executeEpisodeOnCallDutyPoliciesAsync", "paging", {
        fail: true,
      });

      const first: ReturnType<typeof takeOver> = takeOver(context);
      await expect(first.running).rejects.toThrow("paging failed");

      expect(steps[steps.length - 1]).toBe("paging");
      expect(steps).not.toContain("channels");
      expect(steps).not.toContain("Episode Created");

      steps = [];
      step(kind.service, "executeEpisodeOnCallDutyPoliciesAsync", "paging");

      await takeOver(context, first.saved[first.saved.length - 1]).running;

      expect(steps).toEqual([
        "on-call rules",
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
    });

    test("created resolved, the job opens no channel for it, and still posts Episode Created", async () => {
      const context: JSONObject = await contextOf(StartingStage.Resolved);

      await takeOver(context).running;

      expect(steps).not.toContain("channels");
      expect(steps).toContain("paging");
      expect(steps).toContain("Episode Created");
      expect(paging.mock.calls[0]![1]).toBe(StartingStage.Resolved);
    });
  });

  /*
   * An episode a grouping rule opens: the engine hands the rule's Episode
   * Owners over with the create, to be told they were added
   * (HandedOverOwners), and what else the rule gives it - an incident
   * rule's member roles, the "Episode Created by grouping rule" entry
   * (GroupingRuleEpisodeAdditions). Added by the engine once the create had
   * returned, a server that stopped right then lost them (#12693).
   */
  describe("opened by a grouping rule (#12693)", () => {
    const RULE_USER: ObjectID = new ObjectID(
      "12693000-0000-4000-8000-000000000001",
    );
    const RULE_TEAM: ObjectID = new ObjectID(
      "12693000-0000-4000-8000-000000000002",
    );
    const ROLE_USER: string = "12693000-0000-4000-8000-000000000003";
    const ROLE: string = "12693000-0000-4000-8000-000000000004";

    function ruleAdditions(): GroupingRuleEpisodeAdditions {
      return {
        ...(kind.givesMemberRoles
          ? { memberRoles: [{ userId: ROLE_USER, roleId: ROLE }] }
          : {}),
        createdEntry: {
          feedInfoInMarkdown:
            "**Episode Created** by grouping rule **Payments storms**",
          moreInformationInMarkdown: "**Rule:** Payments storms",
        },
      };
    }

    // The create a grouping engine hands the episode's service.
    function ruleCreate(): OnCreate<Episode> {
      return {
        createBy: {
          data: kind.episode(),
          props: { isRoot: true },
          miscDataProps: {
            ...HandedOverOwners.toMiscDataProps({
              userIds: [RULE_USER],
              teamIds: [RULE_TEAM],
            }),
            ...GroupingRuleEpisodeAdditionsUtil.toMiscDataProps(
              ruleAdditions(),
            ),
          },
        },
        carryForward: kind.carryForward(StartingStage.Open),
      };
    }

    interface OwnersAdded {
      miscDataProps: {
        ownerUsers: Array<ObjectID>;
        ownerTeams: Array<ObjectID>;
      };
      props: unknown;
      notifyOwners?: boolean | undefined;
    }

    interface AdditionsApplied {
      projectId: ObjectID;
      incidentEpisodeId?: ObjectID | undefined;
      alertEpisodeId?: ObjectID | undefined;
      additions: GroupingRuleEpisodeAdditions;
    }

    test("its owners are told they were added, and what the rule adds is a first step right after them, told to its job", async () => {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create(ruleCreate());
      await until("held messages handed over");

      expect(
        steps.slice(
          steps.indexOf("owners picked"),
          steps.indexOf("owner rules") + 1,
        ),
      ).toEqual(["owners picked", "rule additions", "owner rules"]);

      const owners: OwnersAdded = ownersPicked.mock.calls[0]![0] as never;
      expect(owners.notifyOwners).toBe(true);
      expect(owners.miscDataProps.ownerUsers.map(String)).toEqual([
        RULE_USER.toString(),
      ]);
      expect(owners.miscDataProps.ownerTeams.map(String)).toEqual([
        RULE_TEAM.toString(),
      ]);

      const applied: AdditionsApplied = ruleAdditionsApplied.mock
        .calls[0]![0] as never;
      expect(applied.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(String(applied.incidentEpisodeId || applied.alertEpisodeId)).toBe(
        EPISODE_ID.toString(),
      );
      expect(applied.additions).toEqual(ruleAdditions());

      // Told to its job, right after its owners.
      const done: Array<string> = job.told[job.told.length - 1]!.done;
      expect(
        done.slice(done.indexOf("owners"), done.indexOf("owners") + 2),
      ).toEqual(["owners", "grouping rule additions"]);

      // And kept for it, should this server stop first.
      expect(job.context()).toMatchObject({
        ownerUserIds: [RULE_USER.toString()],
        ownerTeamIds: [RULE_TEAM.toString()],
        notifyOwners: true,
        groupingRuleAdditions: JSON.parse(JSON.stringify(ruleAdditions())),
      });
    });

    test("REGRESSION: its server stopped right after the create - its job still makes the rule's people owners, told, and adds its member roles and entry, before its rules and pages", async () => {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create(ruleCreate());
      await until("held messages handed over");

      // The server stopped before any first step was told to the job.
      const context: JSONObject = job.context();
      jest.restoreAllMocks();
      standInAlways();
      standInFirstSteps();
      standInRest();
      standInJobReads();
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: context,
        isTakeOver: true,
        steps: jobSteps().steps,
      });

      expect(
        steps.slice(
          steps.indexOf("owners picked"),
          steps.indexOf("paging") + 1,
        ),
      ).toEqual([
        "owners picked",
        "rule additions",
        "owner rules",
        "label rules",
        "on-call rules",
        "paging",
      ]);

      const owners: OwnersAdded = ownersPicked.mock.calls[0]![0] as never;
      expect(owners.notifyOwners).toBe(true);
      expect(owners.miscDataProps.ownerUsers.map(String)).toEqual([
        RULE_USER.toString(),
      ]);
      expect(owners.miscDataProps.ownerTeams.map(String)).toEqual([
        RULE_TEAM.toString(),
      ]);
      expect(owners.props).toEqual({ isRoot: true });

      const applied: AdditionsApplied = ruleAdditionsApplied.mock
        .calls[0]![0] as never;
      expect(String(applied.incidentEpisodeId || applied.alertEpisodeId)).toBe(
        EPISODE_ID.toString(),
      );
      expect(applied.additions).toEqual(ruleAdditions());
    });

    test("a job that takes over once they were done here does not add them again", async () => {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);

      await create(ruleCreate());
      await until("held messages handed over");

      standInJobReads();
      steps = [];

      await kind.runJob({
        episodeId: EPISODE_ID,
        context: job.context(),
        isTakeOver: true,
        steps: jobSteps(job.told[job.told.length - 1]).steps,
      });

      expect(steps).toEqual([
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);
    });

    test("a person's create whose body names the same keys gets neither: its owners are added quietly, and no rule's additions", async () => {
      standInFirstSteps();
      standInRest();
      const job: Queued = queued(HandOverResult.Job);
      const asAPerson: OnCreate<Episode> = ruleCreate();
      asAPerson.createBy.props = { userId: CREATOR };

      await create(asAPerson);
      await until("held messages handed over");

      expect(steps).not.toContain("rule additions");
      expect((ownersPicked.mock.calls[0]![0] as OwnersAdded).notifyOwners).toBe(
        false,
      );
      expect(job.context()["notifyOwners"]).toBeUndefined();
      expect(job.context()["groupingRuleAdditions"]).toBeUndefined();
    });
  });
});
