import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertIncidentRuleEngineService from "../../../Server/Services/AlertIncidentRuleEngineService";
import AlertLabelRuleEngineService from "../../../Server/Services/AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "../../../Server/Services/AlertOnCallRuleEngineService";
import AlertOwnerRuleEngineService from "../../../Server/Services/AlertOwnerRuleEngineService";
import AlertPrivacyRuleEngineService from "../../../Server/Services/AlertPrivacyRuleEngineService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import RunbookExecutionService from "../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../Server/Services/RunbookRuleEngineService";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import AiFirstResponder from "../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AIAlertInvestigationRunner from "../../../Server/Utils/AI/SRE/AlertInvestigationRunner";
import IncidentFollowUpCheck from "../../../Server/Utils/AI/SRE/IncidentFollowUpCheck";
import AIIncidentInvestigationRunner from "../../../Server/Utils/AI/SRE/IncidentInvestigationRunner";
import AlertOnCallRulesOnOwnerChange from "../../../Server/Utils/Alert/AlertOnCallRulesOnOwnerChange";
import OnCallPageTiming from "../../../Server/Utils/OnCall/OnCallPageTiming";
import { OnCallRulesPaging } from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import ProductAnalytics from "../../../Server/Utils/ProductAnalytics";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import { PAGING_ATTEMPTS_HERE } from "../../../Server/Utils/RecordCreatedFollowUp/PagingRetriedHere";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import VideoCallRuleExecutor from "../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import { WorkspaceRecord } from "../../../Server/Utils/Workspace/WorkspaceRecordPeople";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { StartingStage } from "../../../Utils/StartingStage";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT'S OR ALERT'S STEPS, SPLIT WITH ITS FOLLOW-UP JOB
 * (RecordCreatedFollowUp, #12323).
 *
 * Its first steps - rules, owners, labels, its pages, grouping - run where
 * it was made, at once, as they always did. The rest - its channels, its
 * Created message and what waited for it, video calls, its SLA, reminders,
 * AI and remediation - is handed to its job, which a worker runs a bounded
 * number at a time: a storm's Slack and Microsoft Teams traffic no longer
 * piles up in the server that made its records. Should that server stop
 * before handing the rest over, the job takes over every step once its
 * lease runs out, and nothing it does is done twice.
 *
 * Each service's real hooks and job methods are driven here with their
 * steps stood in, every step logged in the order it ran.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12323000-0000-4000-8000-000000000101",
);
const RECORD_ID: ObjectID = new ObjectID(
  "12323000-0000-4000-8000-000000000102",
);
const ALERT_ID: ObjectID = new ObjectID("12323000-0000-4000-8000-000000000103");
const PLATFORM_TEAM: ObjectID = new ObjectID(
  "12323000-0000-4000-8000-000000000104",
);
const ON_CALL_USER: ObjectID = new ObjectID(
  "12323000-0000-4000-8000-000000000105",
);
const MONITOR_STATUS_ID: ObjectID = new ObjectID(
  "12323000-0000-4000-8000-000000000106",
);
const FEED_STARTS_AT: Date = new Date("2026-12-03T09:30:00.000Z");

// A policy an on-call rule holds until working hours, and one it pages as observers.
const HELD_POLICY: string = "13595000-0000-4000-8000-000000000107";
const OBSERVER_POLICY: string = "13595000-0000-4000-8000-000000000108";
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

/*
 * The steps of a record's job, handed the paging step the server that made
 * the record left it when it failed there (#13595).
 */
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

// Every stood-in step, in the order they ran.
let steps: Array<string> = [];
let record: WorkspaceRecord = {};

type HookFunction = (...args: Array<unknown>) => Promise<unknown>;
type Spy = SpyInstance<(...args: Array<unknown>) => Promise<unknown>>;

function hookOf(service: unknown, name: string): HookFunction {
  const hooks: Record<string, HookFunction> = service as Record<
    string,
    HookFunction
  >;
  return hooks[name]!.bind(service);
}

// Stands a step in: it is logged, answers `result`, and may end the run.
function step(
  target: unknown,
  method: string,
  name: string,
  options?: { result?: unknown; fail?: boolean; done?: () => void },
): Spy {
  return jest
    .spyOn(
      target as Record<string, (...args: Array<unknown>) => Promise<unknown>>,
      method,
    )
    .mockImplementation((async (): Promise<unknown> => {
      steps.push(name);
      options?.done?.();

      if (options?.fail) {
        throw new Error(`${name} failed`);
      }

      return options?.result;
    }) as never);
}

function chainEnd(): { ended: Promise<void>; end: () => void } {
  let end: () => void = () => {};
  const ended: Promise<void> = new Promise<void>((resolve: () => void) => {
    end = resolve;
  });
  return { ended, end };
}

async function waitFor(ended: Promise<void>): Promise<void> {
  await Promise.race([
    ended,
    new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 2000);
    }),
  ]);
}

// A few turns of the event loop: whatever would still run, has.
async function turns(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 50);
  });
}

interface Queued {
  handOver: ReturnType<typeof jest.fn>;
  // The first steps the create left to the job, with what each needs (#13595).
  left: JSONObject;
  // What the create told the job of its first steps, call by call (#13626).
  told: Array<CreatedFollowUpProgress>;
  // The context the create queued its job with, as Valkey hands it back.
  context: () => JSONObject;
  begin: SpyInstance<typeof RecordCreatedFollowUp.begin>;
}

// The create queues its job, which answers the hand-over with `result`.
function queued(result: HandOverResult, done?: () => void): Queued {
  const left: JSONObject = {};
  const told: Array<CreatedFollowUpProgress> = [];

  const handOver: ReturnType<typeof jest.fn> = jest.fn(
    async (): Promise<HandOverResult> => {
      steps.push(`handed over: ${result}`);
      done?.();
      return result;
    },
  );

  const begin: SpyInstance<typeof RecordCreatedFollowUp.begin> = jest
    .spyOn(RecordCreatedFollowUp, "begin")
    .mockReturnValue({
      handOver: handOver,
      isQueued: () => {
        return result !== HandOverResult.RunHere;
      },
      leaveToJob: (name: string, values: JSONObject = {}): void => {
        steps.push(`left to its job: ${name}`);
        left[name] = JSON.parse(JSON.stringify(values));
      },
      saveFirstStepsProgress: async (
        progress: CreatedFollowUpProgress,
      ): Promise<void> => {
        told.push(JSON.parse(JSON.stringify(progress)));
      },
    } as unknown as RecordCreatedFollowUpHandle);

  return {
    handOver,
    left,
    told,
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

// The records whose held messages were handed over to the job.
let handedOverHolds: Array<WorkspaceRecord> = [];

/*
 * What every test stands in: analytics, and the held messages let go,
 * logged - or handed over to the job, which keeps them held here: these
 * tests have no Valkey to keep them in.
 */
function standInAlways(): void {
  jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation((() => {
    // no analytics in tests
  }) as never);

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

describe("an incident's steps", () => {
  let incidentCreated: Spy;
  let monitorStatus: Spy;
  let ownersPicked: Spy;
  let grouping: Spy;
  let paging: Spy;

  // Its rest, as the job (or this server, without one) runs it.
  function standInRest(): void {
    step(
      IncidentService,
      "handleIncidentWorkspaceOperationsAsync",
      "channels",
      {
        result: [],
      },
    );
    incidentCreated = step(
      IncidentService,
      "createIncidentFeedAsync",
      "Incident Created",
    );
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
    step(VideoCallRuleExecutor, "startCallsForIncident", "video calls");
    step(IncidentSlaService, "createSlaForIncident", "sla");
    step(IncidentService, "refreshReminderSchedule", "reminders");
    step(AIIncidentInvestigationRunner, "investigateNewIncident", "ai", {
      result: true,
    });
    step(AutoRemediationRuleEngineService, "onIncidentCreated", "remediation");
  }

  function standInFirstSteps(): void {
    step(IncidentPrivacyRuleEngineService, "applyRulesToIncident", "privacy");
    step(
      IncidentAlertService,
      "createDeclaredFromAlertsFeedItem",
      "declared from",
    );
    step(IncidentService, "handleIncidentStateChangeAsync", "first state");
    step(IncidentAlertService, "copyAlertOwnersToIncident", "alert owners");
    ownersPicked = step(IncidentService, "addOwners", "owners picked");
    step(IncidentOwnerRuleEngineService, "applyRulesToIncident", "owner rules");
    step(IncidentLabelRuleEngineService, "applyRulesToIncident", "label rules");
    step(
      IncidentOnCallRuleEngineService,
      "applyRulesToIncident",
      "on-call rules",
    );
    step(AiFirstResponder, "onRecordCreated", "first responder");
    step(RunbookRuleEngineService, "applyRulesToIncident", "runbooks");
    paging = step(IncidentService, "executeOnCallDutyPoliciesAsync", "paging");
    grouping = step(
      IncidentGroupingEngineService,
      "processIncident",
      "grouping",
    );
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );
    jest.spyOn(IncidentAlertService, "linkAlertsToIncident").mockResolvedValue({
      linkedAlertIds: [ALERT_ID],
      alreadyLinkedAlertIds: [],
      failed: [],
    } as never);
  }

  function standInMonitorSteps(done?: () => void): void {
    monitorStatus = step(
      IncidentService,
      "handleMonitorStatusChangeAsync",
      "monitor status",
    );
    step(
      IncidentService,
      "disableActiveMonitoringIfManualIncident",
      "pause monitoring",
      { ...(done ? { done } : {}) },
    );
  }

  // The incident, as onCreateSuccess reads it back for its feed.
  function readBack(): Incident {
    const incident: Incident = new Incident();
    incident.id = RECORD_ID;
    incident.projectId = PROJECT_ID;

    const state: IncidentState = new IncidentState();
    state.name = "Investigating";
    incident.currentIncidentState = state;

    const severity: IncidentSeverity = new IncidentSeverity();
    severity.name = "Critical";
    incident.incidentSeverity = severity;

    return incident;
  }

  function onCreate(
    startingStage: StartingStage = StartingStage.Open,
  ): OnCreate<Incident> {
    const incident: Incident = new Incident();
    incident.id = RECORD_ID;
    incident.projectId = PROJECT_ID;

    return {
      createBy: {
        data: incident,
        props: { isRoot: true },
        miscDataProps: {
          ownerTeams: [PLATFORM_TEAM],
          ownerUsers: [ON_CALL_USER],
          notifyOwners: true,
        },
      },
      carryForward: {
        startingStage: startingStage,
        alertIdsToLink: [ALERT_ID],
        acknowledgedAlertStateId: null,
        alertIdsToAcknowledge: [],
        declaredByAlertIncidentRuleName: null,
        carryOverAlertOwners: true,
        feedStartsAt: FEED_STARTS_AT,
      },
    };
  }

  function created(): Incident {
    const incident: Incident = new Incident();
    incident.id = RECORD_ID;
    incident.projectId = PROJECT_ID;
    incident.changeMonitorStatusToId = MONITOR_STATUS_ID;
    incident.declaredAt = FEED_STARTS_AT;
    incident.createdAt = FEED_STARTS_AT;
    return incident;
  }

  async function create(
    hookInput: OnCreate<Incident> = onCreate(),
  ): Promise<void> {
    record = { incidentId: RECORD_ID };
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(readBack() as never);

    await hookOf(IncidentService, "onCreateSuccess")(hookInput, created());
  }

  // The job reads the incident; its feed's read finds it moved on since.
  function jobReads(): void {
    jest
      .spyOn(
        IncidentService as unknown as {
          readCreatedIncidentForFollowUp: () => Promise<Incident>;
        },
        "readCreatedIncidentForFollowUp",
      )
      .mockResolvedValue(created());

    const later: Incident = readBack();
    later.currentIncidentState!.name = "Resolved";
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(later as never);

    // Not resolved by the time its job runs, unless a test says so.
    jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(false);
  }

  test("the create queues its job, named for it, before any step - with what the job needs of the create", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    standInMonitorSteps(end);
    const job: Queued = queued(HandOverResult.Job);

    await create();
    await waitFor(ended);

    expect(job.begin).toHaveBeenCalledTimes(1);
    const queuedWith: {
      recordType: CreatedRecordType;
      recordId: ObjectID;
      projectId: ObjectID;
    } = job.begin.mock.calls[0]![0];
    expect(queuedWith.recordType).toBe(CreatedRecordType.Incident);
    expect(queuedWith.recordId.toString()).toBe(RECORD_ID.toString());
    expect(queuedWith.projectId.toString()).toBe(PROJECT_ID.toString());

    expect(job.context()).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT.toISOString(),
      isCreatedAsRoot: true,
      createdStateName: "Investigating",
      createdSeverityName: "Critical",
      declaredFromAlertIds: [ALERT_ID.toString()],
      carriesOverAlertOwners: true,
      ownerUserIds: [ON_CALL_USER.toString()],
      ownerTeamIds: [PLATFORM_TEAM.toString()],
      notifyOwners: true,
    });

    // Queued before its first steps: before its first state, and its pages.
    for (const firstStep of [
      (IncidentService as unknown as Record<string, unknown>)[
        "handleIncidentStateChangeAsync"
      ],
      paging,
    ]) {
      expect(job.begin.mock.invocationCallOrder[0]!).toBeLessThan(
        (firstStep as unknown as Spy).mock.invocationCallOrder[0]!,
      );
    }
  });

  test("REGRESSION: with a job, the server that made it runs its first steps, then hands the rest over - no channel, Created message or SLA runs here", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    standInMonitorSteps(end);
    queued(HandOverResult.Job);

    await create();
    await waitFor(ended);
    await turns();

    expect(
      steps.filter((name: string): boolean => {
        return name !== "alerts linked";
      }),
    ).toEqual([
      "privacy",
      "declared from",
      "first state",
      "alert owners",
      "owners picked",
      "owner rules",
      "label rules",
      "on-call rules",
      "first responder",
      "runbooks",
      "paging",
      "grouping",
      "owners waited for",
      "handed over: Job",
      /*
       * What waited for Incident Created waits for the job to post it,
       * where the job's server can let it go.
       */
      "held messages handed over",
      // For whoever declared it, with their permissions: never in the job.
      "monitor status",
      "pause monitoring",
    ]);

    expect(handedOverHolds).toEqual([{ incidentId: RECORD_ID }]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(true);
  });

  test("its monitors take their status for whoever declared it, with the create they declared it with", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    standInMonitorSteps(end);
    queued(HandOverResult.Job);
    const hookInput: OnCreate<Incident> = onCreate();

    await create(hookInput);
    await waitFor(ended);

    expect(monitorStatus.mock.calls[0]![1]).toBe(hookInput);
  });

  test("a job that took over already runs every step itself: nothing of the rest runs here", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    standInMonitorSteps(end);
    queued(HandOverResult.TakenOver);

    await create();
    await waitFor(ended);
    await turns();

    expect(steps).toContain("handed over: TakenOver");
    for (const rest of [
      "channels",
      "Incident Created",
      "held messages",
      "sla",
      "reminders",
    ]) {
      expect(steps).not.toContain(rest);
    }
    // The job lets them go, wherever it runs.
    expect(handedOverHolds).toEqual([{ incidentId: RECORD_ID }]);
  });

  test("without a job, every step runs here, in the order it always did", async () => {
    standInFirstSteps();
    standInRest();
    standInMonitorSteps();
    const { ended, end } = chainEnd();
    step(AutoRemediationRuleEngineService, "onIncidentCreated", "remediation", {
      done: end,
    });
    queued(HandOverResult.RunHere);

    await create();
    await waitFor(ended);

    expect(steps.slice(steps.indexOf("owners waited for"))).toEqual([
      "owners waited for",
      "handed over: RunHere",
      "channels",
      "Incident Created",
      "note",
      "held messages",
      "video calls",
      "monitor status",
      "pause monitoring",
      "sla",
      "reminders",
      "ai",
      "remediation",
    ]);
  });

  test("a first step that stops the chain short hands the rest to the job, which posts what waited: nothing is let go here", async () => {
    standInFirstSteps();
    standInRest();
    standInMonitorSteps();
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
      { fail: true },
    );
    const job: Queued = queued(HandOverResult.Job);

    await create();
    await turns();

    expect(job.handOver).toHaveBeenCalledTimes(1);
    expect(steps).not.toContain("held messages");
    expect(steps).not.toContain("channels");
    expect(handedOverHolds).toEqual([{ incidentId: RECORD_ID }]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(true);
  });

  test("a first step that stops the chain short, without a job, lets go of what waited here", async () => {
    standInFirstSteps();
    standInRest();
    standInMonitorSteps();
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
      { fail: true },
    );
    queued(HandOverResult.RunHere);

    await create();
    await turns();

    expect(steps).toContain("held messages");
    expect(steps).not.toContain("Incident Created");
    expect(handedOverHolds).toEqual([]);
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
  });

  /*
   * PAGES THAT FAIL WHERE IT WAS DECLARED (#13595): the "No one was paged"
   * entry its fan-out could not write, say. Only logged before, they were
   * lost: the job, handed the rest, never ran them again. They are left to
   * the job now, with what its on-call rules paged, and the job runs them
   * before the rest.
   */
  describe("pages that fail where it was declared (#13595)", () => {
    function pagingFails(): void {
      paging.mockImplementation((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);
    }

    async function contextOfACreate(): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const { ended, end } = chainEnd();
      standInMonitorSteps(end);
      const job: Queued = queued(HandOverResult.Job);

      await create();
      await waitFor(ended);

      return job.context();
    }

    test("REGRESSION: they are left to its job, with what its on-call rules paged - and every other step of its create runs here as ever", async () => {
      standInFirstSteps();
      standInRest();
      const { ended, end } = chainEnd();
      standInMonitorSteps(end);
      jest
        .spyOn(IncidentOnCallRuleEngineService, "applyRulesToIncident")
        .mockImplementation(async (): Promise<OnCallRulesPaging> => {
          steps.push("on-call rules");
          return rulesPaging();
        });
      pagingFails();
      const job: Queued = queued(HandOverResult.Job);

      await create();
      await waitFor(ended);
      await turns();

      expect(
        steps.filter((name: string): boolean => {
          return name !== "alerts linked";
        }),
      ).toEqual([
        "privacy",
        "declared from",
        "first state",
        "alert owners",
        "owners picked",
        "owner rules",
        "label rules",
        "on-call rules",
        "first responder",
        "runbooks",
        "paging",
        "left to its job: paging",
        "grouping",
        "owners waited for",
        "handed over: Job",
        "held messages handed over",
        "monitor status",
        "pause monitoring",
      ]);
      expect(job.left).toEqual({ paging: RULES_PAGING_LEFT });
    });

    test("REGRESSION: its job runs them first - with what its on-call rules paged where it was declared, at the stage it was declared at - then the rest", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft(),
      });

      expect(steps).toEqual([
        "paging",
        "channels",
        "Incident Created",
        "note",
        "held messages",
        "video calls",
        "sla",
        "reminders",
        "ai",
        "remediation",
      ]);

      const [incident, stage, pagedWith] = paging.mock.calls[
        paging.mock.calls.length - 1
      ]! as [Incident, StartingStage, OnCallRulesPaging];
      expect(incident.id?.toString()).toBe(RECORD_ID.toString());
      expect(stage).toBe(StartingStage.Open);
      expect(pagedWith).toEqual(rulesPaging());
    });

    test("REGRESSION: a run of its job whose pages fail again throws: the next run starts at them, and the rest follows once", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      const saved: Array<CreatedFollowUpProgress> = [];
      paging.mockImplementationOnce((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);

      await expect(
        IncidentService.runCreatedFollowUpJob({
          incidentId: RECORD_ID,
          context: context,
          isTakeOver: false,
          steps: jobStepsLeft({ saved: saved, isFinalAttempt: false }),
        }),
      ).rejects.toThrow("The database is gone");

      expect(steps).toEqual(["paging"]);
      steps = [];

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ progress: saved[saved.length - 1] }),
      });

      expect(steps.slice(0, 3)).toEqual([
        "paging",
        "channels",
        "Incident Created",
      ]);
      expect(
        steps.filter((name: string): boolean => {
          return name === "Incident Created";
        }),
      ).toHaveLength(1);
    });

    test("REGRESSION: on its job's last attempt, pages that fail again are given up on: the rest goes on without them", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      pagingFails();

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ isFinalAttempt: true }),
      });

      expect(steps.slice(0, 3)).toEqual([
        "paging",
        "channels",
        "Incident Created",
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

    test("REGRESSION: without a job, a paging step that fails is run again here, before the rest, with what its on-call rules paged", async () => {
      standInFirstSteps();
      standInRest();
      const { ended, end } = chainEnd();
      standInMonitorSteps();
      step(
        AutoRemediationRuleEngineService,
        "onIncidentCreated",
        "remediation",
        { done: end },
      );
      jest
        .spyOn(IncidentOnCallRuleEngineService, "applyRulesToIncident")
        .mockImplementation(async (): Promise<OnCallRulesPaging> => {
          steps.push("on-call rules");
          return rulesPaging();
        });
      pagingFailsTimes(1);
      queued(HandOverResult.RunHere);

      await create();
      await waitFor(ended);

      expect(steps.slice(steps.indexOf("paging"))).toEqual([
        "paging",
        "left to its job: paging",
        "grouping",
        "owners waited for",
        "handed over: RunHere",
        "paging",
        "channels",
        "Incident Created",
        "note",
        "held messages",
        "video calls",
        "monitor status",
        "pause monitoring",
        "sla",
        "reminders",
        "ai",
        "remediation",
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
      const { ended, end } = chainEnd();
      standInMonitorSteps();
      step(
        AutoRemediationRuleEngineService,
        "onIncidentCreated",
        "remediation",
        { done: end },
      );
      pagingFailsTimes(Number.POSITIVE_INFINITY);
      queued(HandOverResult.RunHere);

      await create();
      await waitFor(ended);

      expect(
        steps.filter((name: string): boolean => {
          return name === "paging";
        }),
      ).toHaveLength(PAGING_ATTEMPTS_HERE);
      expect(steps).toContain("remediation");
    });
  });

  describe("its job", () => {
    async function contextOfACreate(
      startingStage: StartingStage = StartingStage.Open,
    ): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const { ended, end } = chainEnd();
      standInMonitorSteps(end);
      const job: Queued = queued(HandOverResult.Job);

      await create(onCreate(startingStage));
      await waitFor(ended);

      return job.context();
    }

    test("runs the rest in the order it always ran - its monitors' status and paused monitoring left to the server that made it", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      expect(steps).toEqual([
        "channels",
        "Incident Created",
        "note",
        "held messages",
        "video calls",
        "sla",
        "reminders",
        "ai",
        "remediation",
      ]);
      expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(false);
    });

    test("REGRESSION: run once the incident was resolved - behind a storm's jobs - it opens no channel for it, which its resolve could not have archived, and still posts Incident Created and what waited", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(true);

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      expect(steps).not.toContain("channels");
      expect(steps.slice(0, 3)).toEqual([
        "Incident Created",
        "note",
        "held messages",
      ]);
    });

    test("Incident Created is filed when its feed started, naming the state and severity it was declared with", async () => {
      const context: JSONObject = await contextOfACreate();
      jobReads();

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      const [incident, apiKeyActor, feedStartsAt] = incidentCreated.mock
        .calls[0]! as [Incident, unknown, Date];
      expect(incident.currentIncidentState?.name).toBe("Investigating");
      expect(incident.incidentSeverity?.name).toBe("Critical");
      expect(apiKeyActor).toEqual({});
      expect(feedStartsAt).toEqual(FEED_STARTS_AT);
    });

    test("REGRESSION: run again after a step it did, it does not do it again - no second channel or Incident Created", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();

      const first: ReturnType<typeof jobSteps> = jobSteps();
      step(IncidentSlaService, "createSlaForIncident", "sla", { fail: true });
      // The SLA step catches its own failure; the reminders' does not here.
      step(IncidentService, "refreshReminderSchedule", "reminders");
      jest
        .spyOn(ChannelMembersNotAddedNotice, "noteAll")
        .mockImplementationOnce(async (): Promise<never> => {
          steps.push("note");
          throw new Error("The worker stopped");
        });

      await expect(
        IncidentService.runCreatedFollowUpJob({
          incidentId: RECORD_ID,
          context: context,
          isTakeOver: false,
          steps: first.steps,
        }),
      ).rejects.toThrow("The worker stopped");

      expect(steps).toEqual(["channels", "Incident Created", "note"]);
      steps = [];

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps(first.saved[first.saved.length - 1]).steps,
      });

      expect(steps).toEqual([
        "note",
        "held messages",
        "video calls",
        "sla",
        "reminders",
        "ai",
        "remediation",
      ]);
    });

    test("an incident gone since has nothing left to do", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jest
        .spyOn(
          IncidentService as unknown as {
            readCreatedIncidentForFollowUp: () => Promise<Incident | null>;
          },
          "readCreatedIncidentForFollowUp",
        )
        .mockResolvedValue(null);

      await IncidentService.runCreatedFollowUpJob({
        incidentId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobSteps().steps,
      });

      expect(steps).toEqual([]);
    });

    test("an incident that cannot be read is tried again later: the job throws", async () => {
      const context: JSONObject = await contextOfACreate();
      jest
        .spyOn(
          IncidentService as unknown as {
            readCreatedIncidentForFollowUp: () => Promise<Incident | null>;
          },
          "readCreatedIncidentForFollowUp",
        )
        .mockRejectedValue(new Error("The database is gone"));

      await expect(
        IncidentService.runCreatedFollowUpJob({
          incidentId: RECORD_ID,
          context: context,
          isTakeOver: false,
          steps: jobSteps().steps,
        }),
      ).rejects.toThrow("The database is gone");
    });
  });

  describe("its job taking over from a server that stopped (AC1)", () => {
    let firstStates: number = 0;
    let runbooksStarted: number = 0;

    function standInTakeOver(): void {
      standInFirstSteps();
      standInRest();
      standInMonitorSteps();
      jobReads();
      firstStates = 0;
      runbooksStarted = 0;

      jest
        .spyOn(IncidentStateTimelineService, "countBy")
        .mockImplementation((async (): Promise<PositiveNumber> => {
          return new PositiveNumber(firstStates);
        }) as never);
      jest
        .spyOn(RunbookExecutionService, "countBy")
        .mockImplementation((async (): Promise<PositiveNumber> => {
          return new PositiveNumber(runbooksStarted);
        }) as never);
      step(
        IncidentService,
        "releaseCreatedNotificationHeldForOwners",
        "owners told",
      );
    }

    async function contextOf(
      startingStage: StartingStage = StartingStage.Open,
      props: { isRoot: boolean; userId?: ObjectID } = { isRoot: true },
    ): Promise<JSONObject> {
      standInTakeOver();
      const job: Queued = queued(HandOverResult.Job);
      const { ended, end } = chainEnd();
      step(
        IncidentService,
        "disableActiveMonitoringIfManualIncident",
        "pause monitoring",
        { done: end },
      );
      const hookInput: OnCreate<Incident> = onCreate(startingStage);
      hookInput.createBy.props = props;

      await create(hookInput);
      if (StartingStage.Open === startingStage) {
        await waitFor(ended);
      } else {
        await turns();
      }

      const context: JSONObject = job.context();
      jest.restoreAllMocks();
      standInAlways();
      standInTakeOver();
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
        running: IncidentService.runCreatedFollowUpJob({
          incidentId: RECORD_ID,
          context: context,
          isTakeOver: true,
          steps: job.steps,
        }),
      };
    }

    test("REGRESSION: an incident whose server stopped right after its create still gets its rules, owners, pages, grouping and the rest - every step, in order", async () => {
      const context: JSONObject = await contextOf();

      await takeOver(context).running;

      expect(steps).toEqual([
        "privacy",
        "first state",
        "alert owners",
        "owners picked",
        "owner rules",
        "owners told",
        "label rules",
        "runbooks",
        "on-call rules",
        "first responder",
        "paging",
        "grouping",
        // OneUptime declared it: the job may act for it.
        "monitor status",
        "pause monitoring",
        "channels",
        "Incident Created",
        "note",
        "held messages",
        "video calls",
        "sla",
        "reminders",
        "ai",
        "remediation",
      ]);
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

    test("the owners picked on its create are added for it, told as they would have been, and grouping may open an episode", async () => {
      const context: JSONObject = await contextOf();

      await takeOver(context).running;

      const [projectId, incidentId, userIds, teamIds, notify, props, onBehalf] =
        ownersPicked.mock.calls[0]! as [
          ObjectID,
          ObjectID,
          Array<ObjectID>,
          Array<ObjectID>,
          boolean,
          unknown,
          boolean,
        ];
      expect(projectId.toString()).toBe(PROJECT_ID.toString());
      expect(incidentId.toString()).toBe(RECORD_ID.toString());
      expect(userIds.map(String)).toEqual([ON_CALL_USER.toString()]);
      expect(teamIds.map(String)).toEqual([PLATFORM_TEAM.toString()]);
      expect(notify).toBe(true);
      expect(props).toEqual({ isRoot: true });
      expect(onBehalf).toBe(true);

      expect(grouping.mock.calls[0]![1]).toEqual({ mayOpenEpisode: true });
    });

    test("what its server did already is not done again: its first state, and the runbooks its rules started", async () => {
      const context: JSONObject = await contextOf();
      firstStates = 1;
      runbooksStarted = 1;

      await takeOver(context).running;

      expect(steps).not.toContain("first state");
      expect(steps).not.toContain("runbooks");
      expect(steps).toContain("paging");
    });

    test("REGRESSION: a paging step that fails is not done - the job throws, and its next run starts at the pages, nothing before them again", async () => {
      const context: JSONObject = await contextOf();
      step(IncidentService, "executeOnCallDutyPoliciesAsync", "paging", {
        fail: true,
      });

      const first: ReturnType<typeof takeOver> = takeOver(context);
      await expect(first.running).rejects.toThrow("paging failed");

      expect(steps[steps.length - 1]).toBe("paging");
      expect(steps).not.toContain("grouping");
      expect(steps).not.toContain("Incident Created");

      steps = [];
      step(IncidentService, "executeOnCallDutyPoliciesAsync", "paging");

      await takeOver(context, first.saved[first.saved.length - 1]).running;

      expect(steps.slice(0, 4)).toEqual([
        "on-call rules",
        "first responder",
        "paging",
        "grouping",
      ]);
    });

    test("declared by a person, its monitors keep their status: the job never acts with their permissions", async () => {
      const context: JSONObject = await contextOf(StartingStage.Open, {
        isRoot: false,
        userId: ON_CALL_USER,
      });

      await takeOver(context).running;

      expect(steps).not.toContain("monitor status");
      expect(steps).not.toContain("pause monitoring");
      expect(steps).toContain("Incident Created");
    });

    test("declared resolved, the job takes over nothing a resolved incident would not do", async () => {
      const context: JSONObject = await contextOf(StartingStage.Resolved);

      await takeOver(context).running;

      for (const notForResolved of [
        "runbooks",
        "first responder",
        "grouping",
        "monitor status",
        "pause monitoring",
        "channels",
        "sla",
        "remediation",
      ]) {
        expect(steps).not.toContain(notForResolved);
      }
      expect(steps).toContain("paging");
      expect(steps).toContain("Incident Created");
    });
  });
});

describe("an alert's steps", () => {
  let paging: Spy;

  function standInRest(done?: () => void): void {
    step(AlertService, "handleAlertWorkspaceOperationsAsync", "channels", {
      result: [],
    });
    step(AlertService, "createAlertFeedAsync", "Alert Created");
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
    step(VideoCallRuleExecutor, "startCallsForAlert", "video calls");
    step(AlertService, "refreshReminderSchedule", "reminders");
    step(AIAlertInvestigationRunner, "investigateNewAlert", "ai", {
      result: false,
    });
    step(AutoRemediationRuleEngineService, "onAlertCreated", "remediation");
    step(IncidentFollowUpCheck, "onAlertOpened", "follow-up", {
      ...(done ? { done } : {}),
    });
  }

  function standInFirstSteps(): void {
    step(AlertPrivacyRuleEngineService, "applyRulesToAlert", "privacy");
    step(AlertService, "handleAlertStateChangeAsync", "first state");
    step(AlertService, "addOwners", "owners picked");
    step(AlertOwnerRuleEngineService, "applyRulesToAlert", "owner rules");
    step(AlertLabelRuleEngineService, "applyRulesToAlert", "label rules");
    step(
      AlertOnCallRulesOnOwnerChange,
      "waitForOwnersOfCreate",
      "on-call owners",
    );
    step(AlertOnCallRuleEngineService, "applyRulesToAlert", "on-call rules");
    step(AiFirstResponder, "onRecordCreated", "first responder");
    step(RunbookRuleEngineService, "applyRulesToAlert", "runbooks");
    paging = step(
      AlertService,
      "executeAlertOnCallDutyPoliciesAsync",
      "paging",
    );
    step(AlertIncidentRuleEngineService, "applyRulesToAlert", "incident rules");
    step(AlertGroupingEngineService, "processAlert", "grouping");
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );
  }

  function created(): Alert {
    const alert: Alert = new Alert();
    alert.id = RECORD_ID;
    alert.projectId = PROJECT_ID;
    alert.currentAlertStateId = ObjectID.generate();
    alert.createdAt = FEED_STARTS_AT;
    return alert;
  }

  async function create(
    startingStage: StartingStage = StartingStage.Open,
  ): Promise<void> {
    record = { alertId: RECORD_ID };

    const alert: Alert = new Alert();
    alert.id = RECORD_ID;
    alert.projectId = PROJECT_ID;

    await hookOf(AlertService, "onCreateSuccess")(
      {
        createBy: {
          data: alert,
          props: { isRoot: true },
          miscDataProps: { ownerTeams: [PLATFORM_TEAM] },
        },
        carryForward: {
          startingStage: startingStage,
          feedStartsAt: FEED_STARTS_AT,
        },
      } as OnCreate<Alert>,
      created(),
    );
  }

  function jobReads(): void {
    jest
      .spyOn(
        AlertService as unknown as {
          readCreatedAlertForFollowUp: () => Promise<Alert>;
        },
        "readCreatedAlertForFollowUp",
      )
      .mockResolvedValue(created());

    // Not resolved by the time its job runs, unless a test says so.
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);
  }

  test("REGRESSION: with a job, the server that made it runs its first steps - its pages and incident rules among them - then hands the rest over", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    const job: Queued = queued(HandOverResult.Job, end);

    await create();
    await waitFor(ended);
    await turns();

    /*
     * Grouping runs before the pages (#13515): a grouping rule that notifies
     * on the episode instead of each alert decides there whether the alert's
     * own pages, owner emails and channels are skipped.
     */
    expect(steps).toEqual([
      "privacy",
      "first state",
      "owners picked",
      "owner rules",
      "label rules",
      "on-call owners",
      "on-call rules",
      "first responder",
      "runbooks",
      "grouping",
      "paging",
      "incident rules",
      "owners waited for",
      "handed over: Job",
      "held messages handed over",
    ]);
    expect(handedOverHolds).toEqual([{ alertId: RECORD_ID }]);
    expect(job.context()).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT.toISOString(),
      ownerUserIds: [],
      ownerTeamIds: [PLATFORM_TEAM.toString()],
      // Only an internal create's ask - a monitor's (#12533) - notifies them.
      notifyOwners: false,
    });
    expect(WorkspaceCreatedMessageFirst.isHeld(record)).toBe(true);
  });

  test("its job runs the rest in the order it always ran, the check of an open incident last", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    const job: Queued = queued(HandOverResult.Job, end);
    await create();
    await waitFor(ended);
    steps = [];
    jobReads();

    await AlertService.runCreatedFollowUpJob({
      alertId: RECORD_ID,
      context: job.context(),
      isTakeOver: false,
      steps: jobSteps().steps,
    });

    expect(steps).toEqual([
      "channels",
      "Alert Created",
      "note",
      "held messages",
      "video calls",
      "reminders",
      "ai",
      "remediation",
      "follow-up",
    ]);
  });

  test("REGRESSION: its job, run once the alert was resolved, opens no channel for it, and still posts Alert Created and what waited", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    const job: Queued = queued(HandOverResult.Job, end);
    await create();
    await waitFor(ended);
    steps = [];
    jobReads();
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(true);

    await AlertService.runCreatedFollowUpJob({
      alertId: RECORD_ID,
      context: job.context(),
      isTakeOver: false,
      steps: jobSteps().steps,
    });

    expect(steps).not.toContain("channels");
    expect(steps.slice(0, 3)).toEqual([
      "Alert Created",
      "note",
      "held messages",
    ]);
  });

  test("without a job, every step runs here, in the order it always did", async () => {
    standInFirstSteps();
    const { ended, end } = chainEnd();
    standInRest(end);
    queued(HandOverResult.RunHere);

    await create();
    await waitFor(ended);

    expect(steps.slice(steps.indexOf("owners waited for"))).toEqual([
      "owners waited for",
      "handed over: RunHere",
      "channels",
      "Alert Created",
      "note",
      "held messages",
      "video calls",
      "reminders",
      "ai",
      "remediation",
      "follow-up",
    ]);
  });

  test("REGRESSION (AC1): its job taking over from a server that stopped runs every step - its pages and incident rules among them - then the rest", async () => {
    standInFirstSteps();
    standInRest();
    const { ended, end } = chainEnd();
    const job: Queued = queued(HandOverResult.Job, end);
    await create();
    await waitFor(ended);
    const context: JSONObject = job.context();

    jest.restoreAllMocks();
    standInAlways();
    standInFirstSteps();
    standInRest();
    jobReads();
    jest
      .spyOn(AlertStateTimelineService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);
    jest
      .spyOn(RunbookExecutionService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);
    step(
      AlertService,
      "releaseCreatedNotificationHeldForOwners",
      "owners told",
    );
    steps = [];

    await AlertService.runCreatedFollowUpJob({
      alertId: RECORD_ID,
      context: context,
      isTakeOver: true,
      steps: jobSteps().steps,
    });

    /*
     * Grouping before the pages, as where it was made (#13515), and its
     * owners told once grouping has decided whether the alert's own
     * notifications are skipped for its episode's.
     */
    expect(steps).toEqual([
      "privacy",
      "first state",
      "owners picked",
      "owner rules",
      "label rules",
      "runbooks",
      "grouping",
      "owners told",
      "on-call rules",
      "first responder",
      "paging",
      "incident rules",
      "channels",
      "Alert Created",
      "note",
      "held messages",
      "video calls",
      "reminders",
      "ai",
      "remediation",
      "follow-up",
    ]);
    expect(paging.mock.calls[0]![1]).toBe(StartingStage.Open);
  });

  /*
   * PAGES THAT FAIL WHERE IT WAS MADE (#13595): the "Alert notifications
   * suppressed" or "No one was paged" entry its fan-out could not write,
   * say. They are left to the job, with what its on-call rules paged, and
   * the job runs them before the rest - skipped as grouping decided.
   */
  describe("pages that fail where it was made (#13595)", () => {
    function pagingFails(): void {
      paging.mockImplementation((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);
    }

    async function contextOfACreate(): Promise<JSONObject> {
      standInFirstSteps();
      standInRest();
      const { ended, end } = chainEnd();
      const job: Queued = queued(HandOverResult.Job, end);

      await create();
      await waitFor(ended);
      await turns();

      return job.context();
    }

    test("REGRESSION: they are left to its job, with what its on-call rules paged - and every other step of its create runs here as ever", async () => {
      standInFirstSteps();
      standInRest();
      jest
        .spyOn(AlertOnCallRuleEngineService, "applyRulesToAlert")
        .mockImplementation(async (): Promise<OnCallRulesPaging> => {
          steps.push("on-call rules");
          return rulesPaging();
        });
      pagingFails();
      const { ended, end } = chainEnd();
      const job: Queued = queued(HandOverResult.Job, end);

      await create();
      await waitFor(ended);
      await turns();

      expect(steps).toEqual([
        "privacy",
        "first state",
        "owners picked",
        "owner rules",
        "label rules",
        "on-call owners",
        "on-call rules",
        "first responder",
        "runbooks",
        "grouping",
        "paging",
        "left to its job: paging",
        "incident rules",
        "owners waited for",
        "handed over: Job",
        "held messages handed over",
      ]);
      expect(job.left).toEqual({ paging: RULES_PAGING_LEFT });
    });

    test("REGRESSION: its job runs them first - with what its on-call rules paged where it was made, at the stage it was made at - then the rest", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();

      await AlertService.runCreatedFollowUpJob({
        alertId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft(),
      });

      expect(steps).toEqual([
        "paging",
        "channels",
        "Alert Created",
        "note",
        "held messages",
        "video calls",
        "reminders",
        "ai",
        "remediation",
        "follow-up",
      ]);

      const [alert, stage, pagedWith, suppression] = paging.mock.calls[
        paging.mock.calls.length - 1
      ]! as [Alert, StartingStage, OnCallRulesPaging, unknown];
      expect(alert.id?.toString()).toBe(RECORD_ID.toString());
      expect(stage).toBe(StartingStage.Open);
      expect(pagedWith).toEqual(rulesPaging());
      // No grouping rule skipped its pages.
      expect(suppression).toBeUndefined();
    });

    test("REGRESSION: grouped by a rule that notifies on the episode instead of each alert, its job's pages are skipped as grouping decided, and say which rule did", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule.name = "Consolidate flapping alerts";
      jest
        .spyOn(
          AlertService as unknown as {
            readSuppressingGroupingRule: () => Promise<AlertGroupingRule>;
          },
          "readSuppressingGroupingRule",
        )
        .mockResolvedValue(rule);

      await AlertService.runCreatedFollowUpJob({
        alertId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft(),
      });

      expect(paging.mock.calls[paging.mock.calls.length - 1]![3]).toEqual({
        suppress: true,
        ruleName: "Consolidate flapping alerts",
      });
      // Its own channels skipped too, as ever.
      expect(steps).not.toContain("channels");
    });

    test("REGRESSION: a run of its job whose pages fail again throws: the next run starts at them, and the rest follows once", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      const saved: Array<CreatedFollowUpProgress> = [];
      paging.mockImplementationOnce((async (): Promise<never> => {
        steps.push("paging");
        throw new Error("The database is gone");
      }) as never);

      await expect(
        AlertService.runCreatedFollowUpJob({
          alertId: RECORD_ID,
          context: context,
          isTakeOver: false,
          steps: jobStepsLeft({ saved: saved, isFinalAttempt: false }),
        }),
      ).rejects.toThrow("The database is gone");

      expect(steps).toEqual(["paging"]);
      steps = [];

      await AlertService.runCreatedFollowUpJob({
        alertId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ progress: saved[saved.length - 1] }),
      });

      expect(steps.slice(0, 3)).toEqual([
        "paging",
        "channels",
        "Alert Created",
      ]);
      expect(
        steps.filter((name: string): boolean => {
          return name === "Alert Created";
        }),
      ).toHaveLength(1);
    });

    test("REGRESSION: on its job's last attempt, pages that fail again are given up on: the rest goes on without them", async () => {
      const context: JSONObject = await contextOfACreate();
      steps = [];
      jobReads();
      pagingFails();

      await AlertService.runCreatedFollowUpJob({
        alertId: RECORD_ID,
        context: context,
        isTakeOver: false,
        steps: jobStepsLeft({ isFinalAttempt: true }),
      });

      expect(steps.slice(0, 3)).toEqual([
        "paging",
        "channels",
        "Alert Created",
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

    test("REGRESSION: without a job, a paging step that fails is run again here, before the rest, with what its on-call rules paged", async () => {
      standInFirstSteps();
      pagingFailsTimes(1);
      const { ended, end } = chainEnd();
      standInRest(end);
      jest
        .spyOn(AlertOnCallRuleEngineService, "applyRulesToAlert")
        .mockImplementation(async (): Promise<OnCallRulesPaging> => {
          steps.push("on-call rules");
          return rulesPaging();
        });
      queued(HandOverResult.RunHere);

      await create();
      await waitFor(ended);

      expect(steps.slice(steps.indexOf("paging"))).toEqual([
        "paging",
        "left to its job: paging",
        "incident rules",
        "owners waited for",
        "handed over: RunHere",
        "paging",
        "channels",
        "Alert Created",
        "note",
        "held messages",
        "video calls",
        "reminders",
        "ai",
        "remediation",
        "follow-up",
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
      pagingFailsTimes(Number.POSITIVE_INFINITY);
      const { ended, end } = chainEnd();
      standInRest(end);
      queued(HandOverResult.RunHere);

      await create();
      await waitFor(ended);

      expect(
        steps.filter((name: string): boolean => {
          return name === "paging";
        }),
      ).toHaveLength(PAGING_ATTEMPTS_HERE);
      expect(steps.slice(-2)).toEqual(["remediation", "follow-up"]);
    });
  });
});
