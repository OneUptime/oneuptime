import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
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
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertIncidentRuleEngineService from "../../../Server/Services/AlertIncidentRuleEngineService";
import AlertLabelRuleEngineService from "../../../Server/Services/AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "../../../Server/Services/AlertOnCallRuleEngineService";
import AlertOwnerRuleEngineService from "../../../Server/Services/AlertOwnerRuleEngineService";
import AlertPrivacyRuleEngineService from "../../../Server/Services/AlertPrivacyRuleEngineService";
import AlertService from "../../../Server/Services/AlertService";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "../../../Server/Services/IncidentEpisodePrivacyRuleEngineService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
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
  RECORD_CREATED_FOLLOW_UP_JOB,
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
 * A NEW RECORD'S ON-CALL ENTRY, WRITTEN ONCE EVEN WHEN ITS WRITE FAILS ON
 * THE SERVER THAT MADE THE RECORD (#13595).
 *
 * Three entries of a new record's feed are written by its paging step, and
 * written so that a failed write fails the step, which runs again: "No one
 * was paged" for a record created already acknowledged (#13554), "Alert
 * notifications suppressed" for an alert a grouping rule notifies on the
 * episode for (#13540), and an episode's "On-Call Policy Executed" (#13595).
 * The follow-up job runs a failed step again - but the paging step runs
 * where the record was made, in its create chain, and the chain only logged
 * a step that failed. It went on, handed the rest to the job, and the job
 * never ran the step again: on a server that kept running, the entry was
 * lost. Now the chain leaves the failed step to the job, which runs it again
 * before the rest - paging nobody twice, and writing the entry once.
 *
 * Each record's real create chain runs here, with its real on-call fan-out
 * and its real follow-up job: the handle that hands the rest over, on a job
 * stood in for BullMQ's, and the worker's run of it, run again as BullMQ
 * runs it whenever a run throws. Every other step is stood in, and so is
 * what the database holds - the claim of the start of the record's on-call
 * policies, the execution logs its pages leave behind, its feed - read as
 * the database reads it. Nobody is paged: the pages are watched, not sent.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13595000-0000-4000-8000-000000000201",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13595000-0000-4000-8000-000000000202",
);
const PRIMARY: string = "13595000-0000-4000-8000-00000000020a";
const DATABASE: string = "13595000-0000-4000-8000-00000000020b";
const FEED_STARTS_AT: Date = new Date("2026-12-10T09:30:00.000Z");
const RULE_NAME: string = "Consolidate flapping alerts";

const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

// The `%...%` around what a case-insensitive LIKE looks for.
const LIKE_WILDCARDS: RegExp = /^%|%$/g;

type AnyFunction = (...args: Array<unknown>) => Promise<unknown>;
type Mock = ReturnType<typeof jest.fn>;

type CreatedRecord = Incident | Alert | AlertEpisode | IncidentEpisode;

// The entry each test is about, as its first words find it.
enum Entry {
  NotRun = "No one was paged.",
  Suppressed = "Alert notifications suppressed",
  Executed = "On-Call Policy Executed",
}

interface RecordKind {
  name: string;
  service: unknown;
  // The entries its paging step writes.
  entries: Array<Entry>;
  feedService: unknown;
  // Its feed's columns: the one that names the record, and its event type.
  recordKey: string;
  eventTypeKey: string;
  onCallEventType: string;
  // Every step of its create but the pages, and of its job's rest, stood in.
  standInSteps: (grouping: { suppressed: boolean }) => void;
  // What its job reads of it.
  standInJobReads: (grouping: { suppressed: boolean }) => void;
  // Its create, as the database hands it to onCreateSuccess.
  create: (stage: StartingStage) => Promise<void>;
  // The step that says its rest ran: its "Created" entry.
  createdStep: string;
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

function policies(): Array<OnCallDutyPolicy> {
  return [PRIMARY, DATABASE].map((id: string): OnCallDutyPolicy => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = id;
    policy.name = id === PRIMARY ? "Primary" : "Database";
    return policy;
  });
}

function withItsPolicies<T extends CreatedRecord>(record: T): T {
  record.id = RECORD_ID;
  record.projectId = PROJECT_ID;
  record.createdAt = FEED_STARTS_AT;
  record.onCallDutyPolicies = policies();
  return record;
}

function onCreateOf<T extends CreatedRecord>(
  data: T,
  stage: StartingStage,
): OnCreate<T> {
  return {
    createBy: {
      data: data,
      props: { isRoot: true },
      miscDataProps: {},
    },
    carryForward: {
      startingStage: stage,
      feedStartsAt: FEED_STARTS_AT,
    },
  } as OnCreate<T>;
}

function hook(service: unknown): AnyFunction {
  return asStubbed(service)["onCreateSuccess"]!.bind(service);
}

// No on-call rule pages anything more.
function noRulesPaging(): OnCallRulesPaging {
  return getNoOnCallRulesPaging();
}

const INCIDENT: RecordKind = {
  name: "incident",
  service: IncidentService,
  entries: [Entry.NotRun],
  feedService: IncidentFeedService,
  recordKey: "incidentId",
  eventTypeKey: "incidentFeedEventType",
  onCallEventType: IncidentFeedEventType.OnCallPolicy,
  createdStep: "Incident Created",
  standInSteps: (): void => {
    jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation((() => {
      // no analytics in tests
    }) as never);
    step(IncidentPrivacyRuleEngineService, "applyRulesToIncident", "privacy");
    step(IncidentService, "handleIncidentStateChangeAsync", "first state");
    step(IncidentService, "addOwners", "owners picked");
    step(IncidentOwnerRuleEngineService, "applyRulesToIncident", "owner rules");
    step(IncidentLabelRuleEngineService, "applyRulesToIncident", "label rules");
    step(
      IncidentOnCallRuleEngineService,
      "applyRulesToIncident",
      "on-call rules",
      noRulesPaging(),
    );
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

    // The incident, as its create reads it back for its feed.
    const incident: Incident = new Incident();
    incident.id = RECORD_ID;
    incident.projectId = PROJECT_ID;
    const state: IncidentState = new IncidentState();
    state.name = "Acknowledged";
    incident.currentIncidentState = state;
    const severity: IncidentSeverity = new IncidentSeverity();
    severity.name = "Critical";
    incident.incidentSeverity = severity;
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incident as never);

    // Its rest, in its job.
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
      .mockResolvedValue(withItsPolicies(new Incident()));
    jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(false);
  },
  create: async (stage: StartingStage): Promise<void> => {
    await hook(IncidentService)(
      onCreateOf(withItsPolicies(new Incident()), stage),
      withItsPolicies(new Incident()),
    );
  },
};

const ALERT: RecordKind = {
  name: "alert",
  service: AlertService,
  entries: [Entry.NotRun, Entry.Suppressed],
  feedService: AlertFeedService,
  recordKey: "alertId",
  eventTypeKey: "alertFeedEventType",
  onCallEventType: AlertFeedEventType.OnCallPolicy,
  createdStep: "Alert Created",
  standInSteps: (grouping: { suppressed: boolean }): void => {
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
    step(
      AlertOnCallRuleEngineService,
      "applyRulesToAlert",
      "on-call rules",
      noRulesPaging(),
    );
    step(AiFirstResponder, "onRecordCreated", "first responder");
    step(RunbookRuleEngineService, "applyRulesToAlert", "runbooks");
    // A rule that notifies on the episode instead of each alert grouped it, or none did.
    step(
      AlertGroupingEngineService,
      "processAlert",
      "grouping",
      grouping.suppressed
        ? {
            grouped: true,
            episodeId: ObjectID.generate(),
            suppressAlertNotifications: true,
            matchedRuleName: RULE_NAME,
          }
        : { grouped: false },
    );
    step(AlertIncidentRuleEngineService, "applyRulesToAlert", "incident rules");
    step(
      WorkspaceRuleOwnersOnCreate,
      "waitForOwnersOfCreate",
      "owners waited for",
    );

    // Its rest, in its job.
    step(AlertService, "handleAlertWorkspaceOperationsAsync", "channels", []);
    step(AlertService, "createAlertFeedAsync", "Alert Created");
    step(ChannelMembersNotAddedNotice, "noteAll", "note");
    step(VideoCallRuleExecutor, "startCallsForAlert", "video calls");
    step(AlertService, "refreshReminderSchedule", "reminders");
    step(AIAlertInvestigationRunner, "investigateNewAlert", "ai", false);
    step(AutoRemediationRuleEngineService, "onAlertCreated", "remediation");
    step(IncidentFollowUpCheck, "onAlertOpened", "follow-up");
  },
  standInJobReads: (grouping: { suppressed: boolean }): void => {
    jest
      .spyOn(asStubbed(AlertService), "readCreatedAlertForFollowUp")
      .mockResolvedValue(withItsPolicies(new Alert()));
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);

    // The membership grouping made names the rule (#13540).
    const rule: AlertGroupingRule = new AlertGroupingRule();
    rule.name = RULE_NAME;
    jest
      .spyOn(asStubbed(AlertService), "readSuppressingGroupingRule")
      .mockResolvedValue(grouping.suppressed ? rule : null);
  },
  create: async (stage: StartingStage): Promise<void> => {
    const alert: Alert = withItsPolicies(new Alert());
    alert.currentAlertStateId = ObjectID.generate();

    await hook(AlertService)(
      onCreateOf(withItsPolicies(new Alert()), stage),
      alert,
    );
  },
};

function episodeKind(data: {
  name: string;
  service: typeof AlertEpisodeService | typeof IncidentEpisodeService;
  episode: () => AlertEpisode | IncidentEpisode;
  feedService: unknown;
  recordKey: string;
  eventTypeKey: string;
  onCallEventType: string;
  privacyRules: unknown;
  ownerRules: unknown;
  labelRules: unknown;
  onCallRules: unknown;
}): RecordKind {
  return {
    name: data.name,
    service: data.service,
    entries: [Entry.NotRun, Entry.Executed],
    feedService: data.feedService,
    recordKey: data.recordKey,
    eventTypeKey: data.eventTypeKey,
    onCallEventType: data.onCallEventType,
    createdStep: "Episode Created",
    standInSteps: (): void => {
      step(data.privacyRules, "applyRulesToEpisode", "privacy");
      step(data.service, "changeEpisodeState", "first state");
      step(OwnerRuleAssignment, "addOwnersPickedOnCreate", "owners picked");
      step(data.ownerRules, "applyRulesToEpisode", "owner rules");
      step(data.labelRules, "applyRulesToEpisode", "label rules");
      step(
        data.onCallRules,
        "applyRulesToEpisode",
        "on-call rules",
        noRulesPaging(),
      );
      step(
        WorkspaceRuleOwnersOnCreate,
        "waitForOwnersOfCreate",
        "owners waited for",
      );

      // The episode, as its fan-out reads its policies back.
      jest
        .spyOn(asStubbed(data.service), "findOneById")
        .mockImplementation(async (): Promise<unknown> => {
          return withItsPolicies(data.episode());
        });
      jest.spyOn(asStubbed(data.service), "updateOneById").mockResolvedValue(1);

      // Its rest, in its job.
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
        .mockResolvedValue(withItsPolicies(data.episode()));
      jest
        .spyOn(asStubbed(data.service), "isEpisodeResolved")
        .mockResolvedValue(false);
    },
    create: async (stage: StartingStage): Promise<void> => {
      const episode: AlertEpisode | IncidentEpisode = withItsPolicies(
        data.episode(),
      );
      const state: ObjectID = ObjectID.generate();

      if (episode instanceof AlertEpisode) {
        episode.currentAlertStateId = state;
      } else {
        episode.currentIncidentStateId = state;
      }

      await hook(data.service)(
        onCreateOf(withItsPolicies(data.episode()), stage),
        episode,
      );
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
  onCallEventType: AlertEpisodeFeedEventType.OnCallPolicy,
  privacyRules: AlertEpisodePrivacyRuleEngineService,
  ownerRules: AlertEpisodeOwnerRuleEngineService,
  labelRules: AlertEpisodeLabelRuleEngineService,
  onCallRules: AlertEpisodeOnCallRuleEngineService,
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
  onCallEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
  privacyRules: IncidentEpisodePrivacyRuleEngineService,
  ownerRules: IncidentEpisodeOwnerRuleEngineService,
  labelRules: IncidentEpisodeLabelRuleEngineService,
  onCallRules: IncidentEpisodeOnCallRuleEngineService,
});

// A row of a record's feed, as the database holds it.
interface FeedRow {
  recordId: string;
  projectId: string;
  eventType: string;
  text: string;
}

// Whether the start of its on-call policies is claimed, as its row holds it.
let marked: boolean = false;
// The policies an execution log of the record names.
let logs: Array<string> = [];
// Its feed, as the database holds it.
let feedRows: Array<FeedRow> = [];
// How many of the next writes to its feed fail.
let writesToFail: number = 0;

let executePolicy: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
let claims: Mock;

/*
 * The feed read as the database reads it: the record's own entries of the
 * kind asked for, in its project, whose text has what the query looks for
 * (the `%...%` of its case-insensitive LIKE).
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
 * What the record's fan-out reads and writes, as the database answers: the
 * start of its policies claimed only while unclaimed, the execution logs
 * its pages leave behind, its policies' names, and its feed - the next
 * writes failing when a test says so.
 */
function standInDatabase(kind: RecordKind): void {
  marked = false;
  logs = [];
  feedRows = [];
  writesToFail = 0;

  claims = jest.fn(async (): Promise<boolean> => {
    if (marked) {
      return false;
    }

    marked = true;
    return true;
  });
  jest
    .spyOn(asStubbed(kind.service), "claimOnCallPoliciesStart")
    .mockImplementation(claims as never);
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
  executePolicy = jest
    .spyOn(OnCallDutyPolicyService, "executePolicy")
    .mockImplementation((async (policyId: ObjectID): Promise<void> => {
      logs.push(policyId.toString());
    }) as never) as unknown as typeof executePolicy;
  jest
    .spyOn(OnCallObserverPaging, "pagePolicies")
    .mockResolvedValue([] as never);
  jest
    .spyOn(OnCallDutyPolicyService, "findBy")
    .mockImplementation((async (): Promise<Array<OnCallDutyPolicy>> => {
      return policies();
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

      steps.push("entry written");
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
      return feedRowsAsRead(kind, read.query)[0] || null;
    }) as never);
}

// The record's follow-up job, as BullMQ holds it.
interface FakeJob {
  name: string;
  data: JSONObject;
  progress: unknown;
  opts: { attempts: number };
  attemptsMade: number;
  changeDelay: Mock;
  updateData: Mock;
  updateProgress: Mock;
  promote: Mock;
  getState: Mock;
  remove: Mock;
}

let job: FakeJob;

// What Valkey hands back of what a job was told: its JSON.
function asKeptByValkey(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value));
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
    changeDelay: jest.fn(async () => {}),
    updateData: jest.fn(async (data: unknown) => {
      job.data = asKeptByValkey(data) as JSONObject;
    }),
    updateProgress: jest.fn(async (progress: unknown) => {
      job.progress = asKeptByValkey(progress);
    }),
    promote: jest.fn(async () => {}),
    getState: jest.fn(async () => {
      return "delayed";
    }),
    remove: jest.fn(async () => {}),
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

/*
 * What every test stands in: the held messages let go, or handed over to
 * the job, which keeps them held here - these tests have no Valkey to keep
 * them in.
 */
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
 * The record is created: its create chain runs, on this server, until it
 * has handed the rest over to its job.
 */
async function create(kind: RecordKind, stage: StartingStage): Promise<void> {
  await kind.create(stage);

  expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);
}

/*
 * A worker runs the record's job as BullMQ does: again, after a run that
 * throws, up to its attempts, from the progress it saved. How many runs it
 * took; every run failed when it never got to the end.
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

afterEach(async () => {
  await CreateChainsInFlight.waitForAll(5000);
  jest.restoreAllMocks();
});

// The rows of the record's feed that are the entry.
function entriesOf(entry: Entry): Array<FeedRow> {
  return feedRows.filter((row: FeedRow): boolean => {
    return row.text.includes(entry);
  });
}

// How it starts, and how grouping decides, for the entry to be written.
function setUpFor(entry: Entry): {
  stage: StartingStage;
  grouping: { suppressed: boolean };
} {
  return {
    stage:
      entry === Entry.NotRun ? StartingStage.Acknowledged : StartingStage.Open,
    grouping: { suppressed: entry === Entry.Suppressed },
  };
}

// Each kind of record, with each entry its paging step writes.
const CASES: Array<{ kind: RecordKind; entry: Entry; title: string }> = [
  INCIDENT,
  ALERT,
  ALERT_EPISODE,
  INCIDENT_EPISODE,
].flatMap((kind: RecordKind) => {
  return kind.entries.map((entry: Entry) => {
    return { kind: kind, entry: entry, title: `${kind.name}: "${entry}"` };
  });
});

describe.each(CASES)(
  "a new $title written where it was made, once (#13595)",
  (testCase: { kind: RecordKind; entry: Entry }) => {
    const kind: RecordKind = testCase.kind;
    const entry: Entry = testCase.entry;
    const { stage, grouping } = setUpFor(entry);

    beforeEach(() => {
      steps = [];
      standInHeldMessages();
      standInQueue();
      kind.standInSteps(grouping);
      kind.standInJobReads(grouping);
      standInDatabase(kind);
    });

    // Its pages, all of them, over the create and every run of its job.
    function paged(): Array<string> {
      return executePolicy.mock.calls
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        })
        .sort();
    }

    function pagedAsItShould(): Array<string> {
      return entry === Entry.Executed ? [PRIMARY, DATABASE].sort() : [];
    }

    test("written where it was made: its job, handed the rest, does not page or write it again", async () => {
      await create(kind, stage);

      expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.Rest);
      expect(job.promote).toHaveBeenCalledTimes(1);
      expect(entriesOf(entry)).toHaveLength(1);

      expect(await runJob()).toBe(1);

      expect(entriesOf(entry)).toHaveLength(1);
      expect(paged()).toEqual(pagedAsItShould());
      // Its pages were claimed once, where it was made: the job left them alone.
      expect(claims).toHaveBeenCalledTimes(1);
      expect(steps).toContain(kind.createdStep);
    });

    test("REGRESSION: its write fails where it was made: its job writes it, once, before the rest - nobody is paged twice", async () => {
      writesToFail = 1;

      await create(kind, stage);

      expect(job.name).toBe(RECORD_CREATED_FOLLOW_UP_JOB);
      expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.Rest);
      expect(entriesOf(entry)).toHaveLength(0);
      steps = [];

      expect(await runJob()).toBe(1);

      expect(entriesOf(entry)).toHaveLength(1);
      expect(entriesOf(entry)[0]).toMatchObject({
        recordId: RECORD_ID.toString(),
        projectId: PROJECT_ID.toString(),
        eventType: kind.onCallEventType,
      });
      expect(paged()).toEqual(pagedAsItShould());
      // Its rest still ran, after it.
      expect(steps).toContain(kind.createdStep);
      expect(steps.indexOf("entry written")).toBeLessThan(
        steps.indexOf(kind.createdStep),
      );
    });

    test("REGRESSION: its write fails where it was made and on its job's first run: the job's next run writes it, once", async () => {
      writesToFail = 2;

      await create(kind, stage);
      steps = [];

      expect(await runJob()).toBe(2);

      expect(entriesOf(entry)).toHaveLength(1);
      expect(paged()).toEqual(pagedAsItShould());
      // The rest waited for it, then ran once.
      expect(
        steps.filter((name: string): boolean => {
          return name === kind.createdStep;
        }),
      ).toHaveLength(1);
    });

    if (entry === Entry.Executed) {
      test("REGRESSION: its write fails where it was made: the entry its job writes still says a policy an on-call rule held is not paging yet - the job pages with what the rules paged where it was made", async () => {
        /*
         * An on-call rule holds Database until working hours, as the rules
         * read where it was made. Read again later, they would find the
         * policy on the episode already, and hold it no more: the job pages
         * with what they paged where it was made, never reading them again.
         */
        const onCallRules: SpyInstance<AnyFunction> = jest
          .spyOn(
            asStubbed(
              kind === ALERT_EPISODE
                ? AlertEpisodeOnCallRuleEngineService
                : IncidentEpisodeOnCallRuleEngineService,
            ),
            "applyRulesToEpisode",
          )
          .mockResolvedValueOnce({
            addedPolicyIds: [DATABASE],
            observerPolicyIds: [],
            holds: new Map([[DATABASE, HOLD]]),
          } as never);
        writesToFail = 1;

        await create(kind, stage);

        // Held where it was made.
        const held: { pagingStartsAt?: Date } | undefined =
          executePolicy.mock.calls.find((call: Array<unknown>): boolean => {
            return String(call[0]) === DATABASE;
          })?.[1] as { pagingStartsAt?: Date } | undefined;
        expect(held?.pagingStartsAt).toEqual(HOLD.pagingStartsAt);

        expect(await runJob()).toBe(1);

        expect(onCallRules).toHaveBeenCalledTimes(1);
        expect(paged()).toEqual(pagedAsItShould());
        expect(
          entriesOf(entry).map((row: FeedRow): string => {
            return row.text;
          }),
        ).toEqual([
          `#### On-Call Policy Executed\n\nThe following on-call policies have been executed for this episode:\n\n- Primary\n- Database: not paging yet. ${HOLD.waitingStatusMessage}\n`,
        ]);
      });
    }

    test("REGRESSION: a write that keeps failing holds its rest back until the job's last attempt, which goes on without it", async () => {
      writesToFail = Number.MAX_SAFE_INTEGER;

      await create(kind, stage);
      steps = [];

      expect(await runJob()).toBe(RecordCreatedFollowUp.JOB_ATTEMPTS);

      expect(entriesOf(entry)).toHaveLength(0);
      expect(paged()).toEqual(pagedAsItShould());
      expect(
        steps.filter((name: string): boolean => {
          return name === kind.createdStep;
        }),
      ).toHaveLength(1);
    });
  },
);
