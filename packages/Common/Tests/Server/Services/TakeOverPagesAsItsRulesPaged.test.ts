import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import Queue, { QueueJob } from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeLabelRuleEngineService from "../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeOnCallRuleEngineService from "../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOwnerRuleEngineService from "../../../Server/Services/AlertEpisodeOwnerRuleEngineService";
import AlertEpisodePrivacyRuleEngineService from "../../../Server/Services/AlertEpisodePrivacyRuleEngineService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertIncidentRuleEngineService from "../../../Server/Services/AlertIncidentRuleEngineService";
import AlertLabelRuleEngineService from "../../../Server/Services/AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "../../../Server/Services/AlertOnCallRuleEngineService";
import AlertOwnerRuleEngineService from "../../../Server/Services/AlertOwnerRuleEngineService";
import AlertPrivacyRuleEngineService from "../../../Server/Services/AlertPrivacyRuleEngineService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "../../../Server/Services/IncidentEpisodePrivacyRuleEngineService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import RunbookExecutionService from "../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../Server/Services/RunbookRuleEngineService";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import AiFirstResponder from "../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AIAlertInvestigationRunner from "../../../Server/Utils/AI/SRE/AlertInvestigationRunner";
import IncidentFollowUpCheck from "../../../Server/Utils/AI/SRE/IncidentFollowUpCheck";
import AIIncidentInvestigationRunner from "../../../Server/Utils/AI/SRE/IncidentInvestigationRunner";
import AlertOnCallRulesOnOwnerChange from "../../../Server/Utils/Alert/AlertOnCallRulesOnOwnerChange";
import CreateChainsInFlight from "../../../Server/Utils/CreateChainsInFlight";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import {
  OnCallRulesPaging,
  getNoOnCallRulesPaging,
} from "../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import ProductAnalytics from "../../../Server/Utils/ProductAnalytics";
import RecordCreatedFollowUp, {
  RecordCreatedFollowUpStage,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import OwnerRuleAssignment from "../../../Server/Utils/Rules/OwnerRuleAssignment";
import VideoCallRuleExecutor from "../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { StartingStage } from "../../../Utils/StartingStage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A RECORD'S FOLLOW-UP JOB THAT TAKES ITS CREATE OVER PAGES AS ITS ON-CALL
 * RULES PAGED WHERE IT WAS MADE (#13626).
 *
 * A new incident's, alert's or episode's on-call rules run among its first
 * steps, right before its pages. They add the policies they match to the
 * record - saved on it - and say so in its feed ("On-Call Rule Executed"),
 * and they hold a policy they add that may not page yet: a working-hours
 * rule matched outside its hours, or a rule set to page After OneUptime AI
 * while it looks first. When the server that made the record
 * stopped before its pages, its follow-up job took its steps over and worked
 * the rules out again. By then the policies they had added were on the
 * record, and the rules hold only a policy they add: the held policy paged
 * at once, at night, and the rules - which page their observers every time
 * - wrote their entry a second time.
 *
 * Now the server that made the record tells its job what its rules paged as
 * soon as they ran, and a take-over pages with that; it works the rules out
 * only when nothing was told, and keeps what they paged for a run of the job
 * after one that fails.
 *
 * Each record's real create chain runs, and stops where a test says - right
 * before its pages, or before its rules - its job as Valkey held it then,
 * the handle that keeps it real, on a job stood in for BullMQ's. Then the
 * job takes the record over, run as BullMQ runs it: the real take-over, its
 * real on-call fan-out. The on-call rules are stood in as their engines
 * answer (AlertOnCallRuleEngineService and the others): a policy they add is
 * saved on the record, and held when they add it - not when the record lists
 * it already - and their entry is written whenever they add a policy or page
 * observers. What the database holds is stood in too, read as it reads it.
 * Nobody is paged: the pages are watched, not sent.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13626000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13626000-0000-4000-8000-000000000002",
);
// Picked on its form: pages right away.
const PRIMARY: string = "13626000-0000-4000-8000-00000000000a";
// Added by an on-call rule that pages only during working hours.
const HELD: string = "13626000-0000-4000-8000-00000000000b";
// Paged as observers by the same rule.
const OBSERVERS: string = "13626000-0000-4000-8000-00000000000c";
const FEED_STARTS_AT: Date = new Date("2026-12-10T23:30:00.000Z");

const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};
// The hold of a rule set to page After OneUptime AI, while it looks first.
const AI_HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-10T23:45:00.000Z"),
  waitingStatusMessage:
    "Waiting for OneUptime AI. Paging starts at 23:45 unless it is resolved first.",
  isAiHold: true,
};

type AnyFunction = (...args: Array<unknown>) => Promise<unknown>;

type CreatedRecord = Incident | Alert | AlertEpisode | IncidentEpisode;

interface RecordKind {
  name: string;
  service: unknown;
  // Its on-call fan-out, and the engine of its on-call rules.
  fanOut: string;
  rules: { target: unknown; method: string };
  // Its feed, which the fan-out writes its on-call entries to.
  feedService: unknown;
  recordKey: string;
  eventTypeKey: string;
  // Every step of its create but its rules and pages, taken over or not.
  standInSteps: () => void;
  // What its job reads of it: as the database holds it.
  standInJobReads: () => void;
  // Its create, as the database hands it to onCreateSuccess.
  create: () => Promise<void>;
  // Fails the next run of its job after its rules, before its pages.
  failAfterItsRules: () => void;
  // Whether its fan-out pages the policies it holds in memory, or reads them.
  pagesItsListedPolicies: boolean;
  // Whether its on-call rules can hold a page for OneUptime AI.
  rulesHoldForAi: boolean;
}

// Every stood-in step, in the order it ran.
let steps: Array<string> = [];

function asStubbed(target: unknown): Record<string, AnyFunction> {
  return target as Record<string, AnyFunction>;
}

// Stands a step in: it is logged, and answers `result`.
function step(
  target: unknown,
  method: string,
  name: string,
  result?: unknown,
): void {
  jest
    .spyOn(asStubbed(target), method)
    .mockImplementation((async (): Promise<unknown> => {
      steps.push(name);
      return result;
    }) as never);
}

function policy(id: string): OnCallDutyPolicy {
  const onCallDutyPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
  onCallDutyPolicy._id = id;
  onCallDutyPolicy.name =
    id === PRIMARY ? "Primary" : id === HELD ? "Database" : "Leads";
  return onCallDutyPolicy;
}

// The policies a policy list names, by id.
function idsOf(policies: Array<OnCallDutyPolicy> | undefined): Array<string> {
  return (policies || []).map((listed: OnCallDutyPolicy): string => {
    return (
      listed.id?.toString() ||
      listed._id?.toString() ||
      ""
    ).toLowerCase();
  });
}

/*
 * The record as the database holds it: the policy picked on its form, and
 * those its on-call rules saved on it.
 */
function asTheDatabaseHoldsIt<T extends CreatedRecord>(record: T): T {
  record.id = RECORD_ID;
  record.projectId = PROJECT_ID;
  record.createdAt = FEED_STARTS_AT;
  record.onCallDutyPolicies = [PRIMARY, ...saved].map(policy);
  return record;
}

// The record as its create hands it over: the policy picked on its form.
function asCreated<T extends CreatedRecord>(record: T): T {
  record.id = RECORD_ID;
  record.projectId = PROJECT_ID;
  record.createdAt = FEED_STARTS_AT;
  record.onCallDutyPolicies = [policy(PRIMARY)];
  return record;
}

function onCreateOf<T extends CreatedRecord>(data: T): OnCreate<T> {
  return {
    createBy: {
      data: data,
      props: { isRoot: true },
      miscDataProps: {},
    },
    carryForward: {
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT,
    },
  } as OnCreate<T>;
}

function hook(service: unknown): AnyFunction {
  return asStubbed(service)["onCreateSuccess"]!.bind(service);
}

// The state timeline a take-over reads to see whether its first state is in.
function firstStateIsIn(timeline: unknown): void {
  jest
    .spyOn(asStubbed(timeline), "countBy")
    .mockResolvedValue(new PositiveNumber(1) as never);
}

const INCIDENT: RecordKind = {
  name: "incident",
  service: IncidentService,
  fanOut: "executeOnCallDutyPoliciesAsync",
  rules: {
    target: IncidentOnCallRuleEngineService,
    method: "applyRulesToIncident",
  },
  feedService: IncidentFeedService,
  recordKey: "incidentId",
  eventTypeKey: "incidentFeedEventType",
  pagesItsListedPolicies: true,
  rulesHoldForAi: true,
  standInSteps: (): void => {
    jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation((() => {
      // no analytics in tests
    }) as never);
    step(IncidentPrivacyRuleEngineService, "applyRulesToIncident", "privacy");
    step(IncidentService, "handleIncidentStateChangeAsync", "first state");
    step(IncidentService, "addOwners", "owners picked");
    step(IncidentOwnerRuleEngineService, "applyRulesToIncident", "owner rules");
    step(IncidentLabelRuleEngineService, "applyRulesToIncident", "label rules");
    step(AiFirstResponder, "onRecordCreated", "first responder");
    step(RunbookRuleEngineService, "applyRulesToIncident", "runbooks");
    step(IncidentGroupingEngineService, "processIncident", "grouping");
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );
    step(IncidentService, "handleMonitorStatusChangeAsync", "monitor status");
    step(
      IncidentService,
      "disableActiveMonitoringIfManualIncident",
      "pause monitoring",
    );
    step(
      IncidentService,
      "releaseCreatedNotificationHeldForOwners",
      "owners told",
    );
    firstStateIsIn(IncidentStateTimelineService);
    jest
      .spyOn(RunbookExecutionService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);

    // The incident, as its create and its job read it back for its feed.
    const incident: Incident = new Incident();
    incident.id = RECORD_ID;
    incident.projectId = PROJECT_ID;
    const state: IncidentState = new IncidentState();
    state.name = "Investigating";
    incident.currentIncidentState = state;
    const severity: IncidentSeverity = new IncidentSeverity();
    severity.name = "Critical";
    incident.incidentSeverity = severity;
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incident as never);

    // Its rest.
    step(
      IncidentService,
      "handleIncidentWorkspaceOperationsAsync",
      "channels",
      [],
    );
    step(IncidentService, "createIncidentFeedAsync", "Incident Created");
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
    step(VideoCallRuleExecutor, "startCallsForIncident", "video calls");
    step(IncidentSlaService, "createSlaForIncident", "sla");
    step(IncidentService, "refreshReminderSchedule", "reminders");
    step(AIIncidentInvestigationRunner, "investigateNewIncident", "ai", true);
    step(AutoRemediationRuleEngineService, "onIncidentCreated", "remediation");
  },
  standInJobReads: (): void => {
    jest
      .spyOn(asStubbed(IncidentService), "readCreatedIncidentForFollowUp")
      .mockImplementation(async (): Promise<unknown> => {
        return asTheDatabaseHoldsIt(new Incident());
      });
    jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(false);
  },
  create: async (): Promise<void> => {
    await hook(IncidentService)(
      onCreateOf(asCreated(new Incident())),
      asCreated(new Incident()),
    );
  },
  failAfterItsRules: (): void => {
    failsOnce(AiFirstResponder, "onRecordCreated", "first responder");
  },
};

const ALERT: RecordKind = {
  name: "alert",
  service: AlertService,
  fanOut: "executeAlertOnCallDutyPoliciesAsync",
  rules: { target: AlertOnCallRuleEngineService, method: "applyRulesToAlert" },
  feedService: AlertFeedService,
  recordKey: "alertId",
  eventTypeKey: "alertFeedEventType",
  pagesItsListedPolicies: true,
  rulesHoldForAi: true,
  standInSteps: (): void => {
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
    step(AiFirstResponder, "onRecordCreated", "first responder");
    step(RunbookRuleEngineService, "applyRulesToAlert", "runbooks");
    step(AlertGroupingEngineService, "processAlert", "grouping", {
      grouped: false,
    });
    step(AlertIncidentRuleEngineService, "applyRulesToAlert", "incident rules");
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );
    step(
      AlertService,
      "releaseCreatedNotificationHeldForOwners",
      "owners told",
    );
    firstStateIsIn(AlertStateTimelineService);
    jest
      .spyOn(RunbookExecutionService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);

    // Its rest.
    step(AlertService, "handleAlertWorkspaceOperationsAsync", "channels", []);
    step(AlertService, "createAlertFeedAsync", "Alert Created");
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
    step(VideoCallRuleExecutor, "startCallsForAlert", "video calls");
    step(AlertService, "refreshReminderSchedule", "reminders");
    step(AIAlertInvestigationRunner, "investigateNewAlert", "ai", false);
    step(AutoRemediationRuleEngineService, "onAlertCreated", "remediation");
    step(IncidentFollowUpCheck, "onAlertOpened", "follow-up");
  },
  standInJobReads: (): void => {
    jest
      .spyOn(asStubbed(AlertService), "readCreatedAlertForFollowUp")
      .mockImplementation(async (): Promise<unknown> => {
        return asTheDatabaseHoldsIt(new Alert());
      });
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);
    // No grouping rule skipped its pages.
    jest
      .spyOn(asStubbed(AlertService), "readSuppressingGroupingRule")
      .mockResolvedValue(null);
  },
  create: async (): Promise<void> => {
    const alert: Alert = asCreated(new Alert());
    alert.currentAlertStateId = ObjectID.generate();

    await hook(AlertService)(onCreateOf(asCreated(new Alert())), alert);
  },
  failAfterItsRules: (): void => {
    failsOnce(AiFirstResponder, "onRecordCreated", "first responder");
  },
};

function episodeKind(data: {
  name: string;
  service: typeof AlertEpisodeService | typeof IncidentEpisodeService;
  episode: () => AlertEpisode | IncidentEpisode;
  feedService: unknown;
  recordKey: string;
  eventTypeKey: string;
  rules: unknown;
  privacyRules: unknown;
  ownerRules: unknown;
  labelRules: unknown;
  timeline: unknown;
}): RecordKind {
  return {
    name: data.name,
    service: data.service,
    fanOut: "executeEpisodeOnCallDutyPoliciesAsync",
    rules: { target: data.rules, method: "applyRulesToEpisode" },
    feedService: data.feedService,
    recordKey: data.recordKey,
    eventTypeKey: data.eventTypeKey,
    pagesItsListedPolicies: false,
    rulesHoldForAi: false,
    standInSteps: (): void => {
      step(data.privacyRules, "applyRulesToEpisode", "privacy");
      step(data.service, "changeEpisodeState", "first state");
      step(OwnerRuleAssignment, "addOwnersPickedOnCreate", "owners picked");
      step(data.ownerRules, "applyRulesToEpisode", "owner rules");
      step(data.labelRules, "applyRulesToEpisode", "label rules");
      step(
        WorkspaceRuleOwnersOnCreate,
        "waitForOwnersOfCreate",
        "owners waited for",
      );
      firstStateIsIn(data.timeline);

      // The episode, as its fan-out reads its policies back: as the database holds them.
      jest
        .spyOn(asStubbed(data.service), "findOneById")
        .mockImplementation(async (): Promise<unknown> => {
          if (episodeReadsToFail > 0) {
            episodeReadsToFail--;
            throw new Error("The database is gone");
          }

          return asTheDatabaseHoldsIt(data.episode());
        });
      jest.spyOn(asStubbed(data.service), "updateOneById").mockResolvedValue(1);

      // Its rest.
      step(
        data.service,
        "handleEpisodeWorkspaceOperationsAsync",
        "channels",
        [],
      );
      step(data.service, "createEpisodeCreatedFeed", "Episode Created");
      step(ChannelMembersNotAddedNotice, "noteAll", "note");
    },
    standInJobReads: (): void => {
      jest
        .spyOn(asStubbed(data.service), "readCreatedEpisodeForFollowUp")
        .mockImplementation(async (): Promise<unknown> => {
          return asTheDatabaseHoldsIt(data.episode());
        });
      jest
        .spyOn(asStubbed(data.service), "isEpisodeResolved")
        .mockResolvedValue(false);
    },
    create: async (): Promise<void> => {
      const episode: AlertEpisode | IncidentEpisode = asCreated(data.episode());
      const state: ObjectID = ObjectID.generate();

      if (episode instanceof AlertEpisode) {
        episode.currentAlertStateId = state;
      } else {
        episode.currentIncidentStateId = state;
      }

      await hook(data.service)(onCreateOf(asCreated(data.episode())), episode);
    },
    failAfterItsRules: (): void => {
      // Its fan-out's first read: the episode's policies.
      episodeReadsToFail = 1;
    },
  };
}

const ALERT_EPISODE: RecordKind = episodeKind({
  name: "alert episode",
  service: AlertEpisodeService,
  episode: (): AlertEpisode => {
    return new AlertEpisode();
  },
  feedService: AlertEpisodeFeedService,
  recordKey: "alertEpisodeId",
  eventTypeKey: "alertEpisodeFeedEventType",
  rules: AlertEpisodeOnCallRuleEngineService,
  privacyRules: AlertEpisodePrivacyRuleEngineService,
  ownerRules: AlertEpisodeOwnerRuleEngineService,
  labelRules: AlertEpisodeLabelRuleEngineService,
  timeline: AlertEpisodeStateTimelineService,
});

const INCIDENT_EPISODE: RecordKind = episodeKind({
  name: "incident episode",
  service: IncidentEpisodeService,
  episode: (): IncidentEpisode => {
    return new IncidentEpisode();
  },
  feedService: IncidentEpisodeFeedService,
  recordKey: "incidentEpisodeId",
  eventTypeKey: "incidentEpisodeFeedEventType",
  rules: IncidentEpisodeOnCallRuleEngineService,
  privacyRules: IncidentEpisodePrivacyRuleEngineService,
  ownerRules: IncidentEpisodeOwnerRuleEngineService,
  labelRules: IncidentEpisodeLabelRuleEngineService,
  timeline: IncidentEpisodeStateTimelineService,
});

// The policies its on-call rules saved on the record, as the database holds them.
let saved: Array<string> = [];
// Every run of its on-call rules, and every "On-Call Rule Executed" entry they wrote.
let ruleRuns: number = 0;
let ruleEntries: number = 0;
// Whether its on-call rules match anything, and whether saving what they add fails.
let rulesMatch: boolean = true;
// How they hold the policy they add.
let ruleHold: OnCallRulePagingHold = HOLD;
let savesFail: boolean = false;
// Whether the server that made the record is the one running, and where it stops.
let isWhereMade: boolean = false;
let stopsBefore: "rules" | "pages" = "pages";
// Its job, as Valkey held it when that server stopped.
let stoppedAt: { data: JSONObject; progress: unknown } | null = null;
// Whether the start of its on-call policies is claimed, and what ran for it.
let marked: boolean = false;
let logs: Array<string> = [];
// The next reads of an episode that fail.
let episodeReadsToFail: number = 0;

let executePolicy: Mock<(policyId: ObjectID) => Promise<void>>;
let pageObservers: Mock<
  (data: { policyIds: Array<string> }) => Promise<Array<string>>
>;

// Fails the next call of `method`, for a run of the job after the record was made.
function failsOnce(target: unknown, method: string, name: string): void {
  let failed: boolean = false;

  jest
    .spyOn(asStubbed(target), method)
    .mockImplementation((async (): Promise<unknown> => {
      steps.push(name);

      if (!failed && !isWhereMade) {
        failed = true;
        throw new Error("The database is gone");
      }

      return undefined;
    }) as never);
}

// The job, as BullMQ holds it.
interface FakeJob {
  name: string;
  data: JSONObject;
  progress: unknown;
  opts: { attempts: number };
  attemptsMade: number;
  changeDelay: Mock<() => Promise<void>>;
  updateData: Mock<(data: unknown) => Promise<void>>;
  updateProgress: Mock<(progress: unknown) => Promise<void>>;
  promote: Mock<() => Promise<void>>;
  getState: Mock<() => Promise<string>>;
  remove: Mock<() => Promise<void>>;
}

let job: FakeJob;

// What Valkey hands back of what a job was told: its JSON.
function asKeptByValkey(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value ?? null));
}

/*
 * Valkey is up, and the record's create adds its job to it: a job stood in
 * for BullMQ's, keeping what it is told, as the queue keeps it.
 */
function standInQueue(): void {
  job = {
    name: "",
    data: {},
    progress: 0,
    opts: { attempts: 1 },
    attemptsMade: 0,
    changeDelay: jest.fn(async (): Promise<void> => {}),
    updateData: jest.fn(async (data: unknown): Promise<void> => {
      job.data = asKeptByValkey(data) as JSONObject;
    }),
    updateProgress: jest.fn(async (progress: unknown): Promise<void> => {
      job.progress = asKeptByValkey(progress);
    }),
    promote: jest.fn(async (): Promise<void> => {}),
    getState: jest.fn(async (): Promise<string> => {
      return "delayed";
    }),
    remove: jest.fn(async (): Promise<void> => {}),
  };

  jest.spyOn(Redis, "getClient").mockReturnValue({} as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(RecordCreatedFollowUp, "getPriority").mockResolvedValue(1);
  jest.spyOn(Queue, "addJob").mockImplementation((async (
    _queueName: unknown,
    _jobId: unknown,
    jobName: string,
    data: JSONObject,
    options: { attempts: number },
  ): Promise<QueueJob> => {
    job.name = jobName;
    job.data = asKeptByValkey(data) as JSONObject;
    job.opts = { attempts: options.attempts };
    return job as unknown as QueueJob;
  }) as never);
}

// The messages held behind "Created": let go, or handed to the job.
function standInHeldMessages(): void {
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
    .mockImplementation(async (): Promise<void> => {
      steps.push("held messages");
    });
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "handOver")
    .mockImplementation(async (): Promise<void> => {
      steps.push("held messages handed over");
    });
}

/*
 * The server that made the record stops: its job keeps what it was told
 * until then - once what was already on its way to Valkey got there.
 */
async function stop(): Promise<void> {
  if (stoppedAt) {
    return;
  }

  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });

  stoppedAt = {
    data: asKeptByValkey(job.data) as JSONObject,
    progress: asKeptByValkey(job.progress),
  };
}

/*
 * The on-call rules of the record, as their engine answers: they match one
 * rule that pages only during working hours - outside them now - with HELD,
 * which it adds, and OBSERVERS, which it pages as observers. A policy the
 * record lists already is not added, nor held: it pages as it always has.
 * What they add is saved on the record - unless the save fails - and put in
 * the list the fan-out pages. Their entry is written whenever they add a
 * policy or page observers.
 */
function standInRules(kind: RecordKind): void {
  jest
    .spyOn(asStubbed(kind.rules.target), kind.rules.method)
    .mockImplementation((async (
      record: CreatedRecord,
    ): Promise<OnCallRulesPaging> => {
      steps.push("on-call rules");

      // The server that made it stopped before its rules ran.
      if (isWhereMade && stopsBefore === "rules") {
        await stop();
        return getNoOnCallRulesPaging();
      }

      ruleRuns++;

      if (!rulesMatch) {
        return getNoOnCallRulesPaging();
      }

      const listed: Array<string> = idsOf(record.onCallDutyPolicies);
      const added: Array<string> = listed.includes(HELD) ? [] : [HELD];

      for (const policyId of added) {
        if (!savesFail && !saved.includes(policyId)) {
          saved.push(policyId);
        }

        record.onCallDutyPolicies = [
          ...(record.onCallDutyPolicies || []),
          policy(policyId),
        ];
      }

      ruleEntries++;

      return {
        addedPolicyIds: added,
        observerPolicyIds: [OBSERVERS],
        holds: new Map<string, OnCallRulePagingHold>(
          added.map((policyId: string): [string, OnCallRulePagingHold] => {
            return [policyId, ruleHold];
          }),
        ),
      };
    }) as never);
}

/*
 * The record's fan-out: where the record was made, it never pages - that
 * server stops right before its pages, or stopped before its rules. In its
 * job, the real one.
 */
function standInFanOut(kind: RecordKind): void {
  const service: Record<string, AnyFunction> = asStubbed(kind.service);
  const real: AnyFunction = service[kind.fanOut]!.bind(kind.service);

  jest.spyOn(service, kind.fanOut).mockImplementation((async (
    ...args: Array<unknown>
  ): Promise<unknown> => {
    if (isWhereMade) {
      await stop();
      return undefined;
    }

    return await real(...args);
  }) as never);
}

/*
 * What the fan-out reads and writes, as the database answers: the start of
 * its policies claimed only while unclaimed, the execution logs each page
 * leaves behind, its policies' names, and its feed.
 */
function standInDatabase(kind: RecordKind): void {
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
    .mockImplementation((async (): Promise<
      Array<OnCallDutyPolicyExecutionLog>
    > => {
      return logs.map((policyId: string): OnCallDutyPolicyExecutionLog => {
        const log: OnCallDutyPolicyExecutionLog =
          new OnCallDutyPolicyExecutionLog();
        log.onCallDutyPolicyId = new ObjectID(policyId);
        return log;
      });
    }) as never);

  executePolicy = jest.fn(async (policyId: ObjectID): Promise<void> => {
    logs.push(policyId.toString());
  });
  jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation(executePolicy as never);

  pageObservers = jest.fn(
    async (data: { policyIds: Array<string> }): Promise<Array<string>> => {
      logs.push(...data.policyIds);
      return [];
    },
  );
  jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockImplementation(pageObservers as never);

  jest
    .spyOn(OnCallDutyPolicyService, "findBy")
    .mockImplementation((async (): Promise<Array<OnCallDutyPolicy>> => {
      return [PRIMARY, HELD].map(policy);
    }) as never);
  jest
    .spyOn(asStubbed(kind.feedService), "create")
    .mockImplementation((async (createBy: {
      data: unknown;
    }): Promise<unknown> => {
      return createBy.data;
    }) as never);
  jest
    .spyOn(asStubbed(kind.feedService), "findOneBy")
    .mockResolvedValue(null as never);
}

/*
 * The record is created, its create chain run until it is done - that
 * server stopped part-way, where the test says; its job is left as Valkey
 * held it then.
 */
async function create(kind: RecordKind): Promise<void> {
  isWhereMade = true;

  await kind.create();
  expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

  isWhereMade = false;
  expect(stoppedAt).not.toBeNull();

  job.data = stoppedAt!.data;
  job.progress = stoppedAt!.progress;
}

/*
 * Its job runs as BullMQ runs it: again after a run that throws, up to its
 * attempts, from the progress it saved. How many runs it took.
 */
async function runJob(): Promise<number> {
  for (let attempt: number = 0; attempt < job.opts.attempts; attempt++) {
    job.attemptsMade = attempt;

    try {
      await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
      return attempt + 1;
    } catch {
      // BullMQ runs it again, from the first step not done.
    }
  }

  return job.opts.attempts + 1;
}

// What a take-over paged, and how often the rules ran and wrote their entry.
interface WhatWasPaged {
  pages: Array<{ policyId: string; pagingStartsAt?: Date }>;
  // Why the policy the rules held waits, as its execution says.
  heldWith: string | null;
  // Whether it waits for OneUptime AI.
  heldForAi: boolean;
  observersPaged: Array<string>;
  ruleRuns: number;
  ruleEntries: number;
}

// How the job paged each policy: the moment a held one starts paging.
function pages(): Array<{ policyId: string; pagingStartsAt?: Date }> {
  return executePolicy.mock.calls.map(
    (call: Array<unknown>): { policyId: string; pagingStartsAt?: Date } => {
      const options: { pagingStartsAt?: Date } = (call[1] || {}) as {
        pagingStartsAt?: Date;
      };

      return {
        policyId: String(call[0]),
        ...(options.pagingStartsAt
          ? { pagingStartsAt: options.pagingStartsAt }
          : {}),
      };
    },
  );
}

afterEach(async () => {
  await CreateChainsInFlight.waitForAll(5000);
  jest.restoreAllMocks();
});

describe.each([INCIDENT, ALERT, ALERT_EPISODE, INCIDENT_EPISODE])(
  "a new $name's follow-up job that takes its create over pages as its on-call rules paged where it was made (#13626)",
  (kind: RecordKind) => {
    beforeEach(() => {
      steps = [];
      saved = [];
      ruleRuns = 0;
      ruleEntries = 0;
      rulesMatch = true;
      ruleHold = HOLD;
      savesFail = false;
      isWhereMade = false;
      stopsBefore = "pages";
      stoppedAt = null;
      marked = false;
      logs = [];
      episodeReadsToFail = 0;

      standInHeldMessages();
      standInQueue();
      kind.standInSteps();
      kind.standInJobReads();
      standInRules(kind);
      standInFanOut(kind);
      standInDatabase(kind);
    });

    /*
     * What was paged, and how often the rules ran and wrote their entry -
     * compared as one, so a run that gets it wrong shows every way it does.
     */
    function whatWasPaged(): WhatWasPaged {
      const held: Array<unknown> | undefined = executePolicy.mock.calls.find(
        (call: Array<unknown>): boolean => {
          return String(call[0]) === HELD;
        },
      );

      return {
        pages: pages().sort(
          (a: { policyId: string }, b: { policyId: string }) => {
            return a.policyId.localeCompare(b.policyId);
          },
        ),
        heldWith:
          (held?.[1] as { waitingStatusMessage?: string } | undefined)
            ?.waitingStatusMessage || null,
        heldForAi:
          (held?.[1] as { isAiHold?: boolean } | undefined)?.isAiHold === true,
        observersPaged: pageObservers.mock.calls.flatMap(
          (call: Array<unknown>) => {
            return (call[0] as { policyIds: Array<string> }).policyIds;
          },
        ),
        ruleRuns: ruleRuns,
        ruleEntries: ruleEntries,
      };
    }

    /*
     * Its policies paged, each once - the one picked on its form now, the
     * one its rules added held as they held it (until working hours, unless
     * a test says otherwise) - and its observers once; its rules run, and
     * their entry written, once.
     */
    function asItsRulesSay(hold: OnCallRulePagingHold = HOLD): WhatWasPaged {
      return {
        pages: [
          { policyId: PRIMARY },
          { policyId: HELD, pagingStartsAt: hold.pagingStartsAt },
        ],
        heldWith: hold.waitingStatusMessage,
        heldForAi: hold.isAiHold === true,
        observersPaged: [OBSERVERS],
        ruleRuns: 1,
        ruleEntries: 1,
      };
    }

    test("REGRESSION: its server stopped right after its rules ran, before its pages: the take-over pages the policy a working-hours rule held, held - and writes no second On-Call Rule Executed entry", async () => {
      await create(kind);

      // Where it was made: the rules ran, and saved the policy they added; nothing paged.
      expect(ruleRuns).toBe(1);
      expect(ruleEntries).toBe(1);
      expect(saved).toEqual([HELD]);
      expect(executePolicy).not.toHaveBeenCalled();
      expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.FirstSteps);

      expect(await runJob()).toBe(1);

      // The rules ran once, where it was made: the take-over paged with what they paged.
      expect(whatWasPaged()).toEqual(asItsRulesSay());
    });

    if (kind.rulesHoldForAi) {
      test("REGRESSION: its server stopped right after its rules ran, before its pages: the take-over pages the policy a rule held for OneUptime AI, held for it - and writes no second entry", async () => {
        ruleHold = AI_HOLD;
        await create(kind);
        expect(ruleRuns).toBe(1);

        expect(await runJob()).toBe(1);

        expect(whatWasPaged()).toEqual(asItsRulesSay(AI_HOLD));
      });
    }

    test("REGRESSION: where it was made, its job is told what its rules paged as soon as they ran - before any page", async () => {
      await create(kind);

      expect(
        (stoppedAt!.progress as { values?: JSONObject }).values?.[
          "on-call rules paging"
        ],
      ).toEqual({
        addedPolicyIds: [HELD],
        observerPolicyIds: [OBSERVERS],
        holds: {
          [HELD]: {
            pagingStartsAt: HOLD.pagingStartsAt.toISOString(),
            waitingStatusMessage: HOLD.waitingStatusMessage,
          },
        },
      });
    });

    test("REGRESSION: its take-over worked its rules out - its server stopped before them - and failed before its pages: the next run pages the held policy held, and writes no second entry", async () => {
      stopsBefore = "rules";
      await create(kind);
      expect(ruleRuns).toBe(0);
      kind.failAfterItsRules();

      expect(await runJob()).toBe(2);

      expect(whatWasPaged()).toEqual(asItsRulesSay());
    });

    test("its server stopped before its rules ran: the take-over works them out itself, and pages the held policy held", async () => {
      stopsBefore = "rules";
      await create(kind);

      // Nothing to page with: the server never got as far as its rules.
      expect(
        (stoppedAt!.progress as { values?: JSONObject } | null)?.values?.[
          "on-call rules paging"
        ],
      ).toBeUndefined();

      expect(await runJob()).toBe(1);

      expect(whatWasPaged()).toEqual(asItsRulesSay());
    });

    test("rules that page nothing: its job is told nothing, and a take-over works them out, paging the policy picked on its form", async () => {
      rulesMatch = false;
      await create(kind);

      expect(
        (stoppedAt!.progress as { values?: JSONObject } | null)?.values?.[
          "on-call rules paging"
        ],
      ).toBeUndefined();

      expect(await runJob()).toBe(1);

      expect(whatWasPaged()).toEqual({
        pages: [{ policyId: PRIMARY }],
        heldWith: null,
        heldForAi: false,
        observersPaged: [],
        ruleRuns: 2,
        ruleEntries: 0,
      });
    });

    if (kind.pagesItsListedPolicies) {
      test("REGRESSION: a policy its rules added whose save failed: the take-over still pages it, held, as it would have been where it was made - and writes no second entry", async () => {
        savesFail = true;
        await create(kind);
        expect(saved).toEqual([]);

        expect(await runJob()).toBe(1);

        expect(whatWasPaged()).toEqual(asItsRulesSay());
      });
    }
  },
);
