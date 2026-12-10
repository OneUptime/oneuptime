import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeLabelRule from "../../../Models/DatabaseModels/AlertEpisodeLabelRule";
import AlertEpisodeOnCallRule from "../../../Models/DatabaseModels/AlertEpisodeOnCallRule";
import AlertEpisodeOwnerRule from "../../../Models/DatabaseModels/AlertEpisodeOwnerRule";
import AlertEpisodePrivacyRule from "../../../Models/DatabaseModels/AlertEpisodePrivacyRule";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeLabelRule from "../../../Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentEpisodeOnCallRule from "../../../Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentEpisodeOwnerRule from "../../../Models/DatabaseModels/IncidentEpisodeOwnerRule";
import IncidentEpisodePrivacyRule from "../../../Models/DatabaseModels/IncidentEpisodePrivacyRule";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import Team from "../../../Models/DatabaseModels/Team";
import Queue, { QueueJob } from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeLabelRuleService from "../../../Server/Services/AlertEpisodeLabelRuleService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeOnCallRuleService from "../../../Server/Services/AlertEpisodeOnCallRuleService";
import AlertEpisodeOwnerRuleService from "../../../Server/Services/AlertEpisodeOwnerRuleService";
import AlertEpisodePrivacyRuleService from "../../../Server/Services/AlertEpisodePrivacyRuleService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import AlertGroupingRuleService from "../../../Server/Services/AlertGroupingRuleService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import HolidayService from "../../../Server/Services/HolidayService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleService from "../../../Server/Services/IncidentEpisodeLabelRuleService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeOnCallRuleService from "../../../Server/Services/IncidentEpisodeOnCallRuleService";
import IncidentEpisodeOwnerRuleService from "../../../Server/Services/IncidentEpisodeOwnerRuleService";
import IncidentEpisodePrivacyRuleService from "../../../Server/Services/IncidentEpisodePrivacyRuleService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentGroupingRuleService from "../../../Server/Services/IncidentGroupingRuleService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import LabelService from "../../../Server/Services/LabelService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import UpdateByID from "../../../Server/Types/Database/UpdateByID";
import CreateChainsInFlight from "../../../Server/Utils/CreateChainsInFlight";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import OnCallObserverPaging from "../../../Server/Utils/OnCall/OnCallObserverPaging";
import OnCallPoliciesExecutedEntry from "../../../Server/Utils/OnCall/OnCallPoliciesExecutedEntry";
import RecordCreatedFollowUp, {
  RecordCreatedFollowUpStage,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import OnCallRulePolicyScope from "../../../Server/Utils/Rules/OnCallRulePolicyScope";
import OwnerRuleAssignment, {
  OwnersAdded,
  OwnersToAssign,
} from "../../../Server/Utils/Rules/OwnerRuleAssignment";
import OwnerRuleFeed from "../../../Server/Utils/Rules/OwnerRuleFeed";
import RuleAddedLabels from "../../../Server/Utils/Rules/RuleAddedLabels";
import RuleRecordScope from "../../../Server/Utils/Rules/RuleRecordScope";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";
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
import type { Mock } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN EPISODE A GROUPING RULE OPENS WITH WAITING RECORDS MATCHES ITS PRIVACY,
 * OWNER, LABEL AND ON-CALL RULES ON THE RAISED SEVERITY AND RENAMED TEXTS
 * ITS FOUNDING RECORDS LEAVE IT WITH (#13653).
 *
 * A grouping rule with "Wait for more alerts/incidents" opens its episode
 * with the oldest waiting record, then adds all founding records under
 * EpisodeMembershipLock - raising the episode's severity to the most severe
 * of them and, when that oldest record went into another episode meanwhile,
 * renaming it (#13624), or taking it out again when none joined (#13596).
 *
 * The episode's create chain (onCreateSuccess) used to evaluate all four
 * rule engines against the stale in-memory createdItem: an episode opened
 * with a Minor alert and raised to Critical by its founding alerts never
 * matched Critical privacy, owner, label or on-call rules, while a follow-up
 * take-over read the stored Critical severity from the database.
 *
 * Now, for an episode opened by a grouping rule (alertGroupingRuleId /
 * incidentGroupingRuleId), both the create chain and the follow-up job read
 * the episode's rule inputs back under EpisodeMembershipLock before matching
 * any rule:
 *   - all four rule engines see the raised severity, renamed title and
 *     description, and labels as the grouping rule left them;
 *   - onCreateSuccess returns without waiting on EpisodeMembershipLock, so
 *     the grouping engine holding the lock while calling create never
 *     deadlocks;
 *   - a manually created episode matches directly in memory without taking
 *     EpisodeMembershipLock;
 *   - an episode the grouping rule took out runs no rules, pages nobody, and
 *     leaves no channels or held messages behind;
 *   - a failed read under the lock leaves the rule and paging steps cleanly
 *     to the follow-up job (PagingLeftToJob / leaveToJob, #13595, #13626)
 *     instead of matching the stale in-memory record.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000001",
);
const GROUPING_RULE_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000002",
);
const STATE_ID: ObjectID = new ObjectID("13653000-0000-4000-8000-000000000003");
const MINOR_SEVERITY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000011",
);
const MAJOR_SEVERITY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000012",
);
const CRITICAL_SEVERITY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000013",
);
const DBA_TEAM_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000021",
);
const MINOR_TEAM_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000022",
);
const CRITICAL_LABEL_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000031",
);
const MINOR_LABEL_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000032",
);
const DBA_POLICY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000041",
);
const LABEL_ESCALATION_POLICY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000042",
);
const MINOR_POLICY_ID: ObjectID = new ObjectID(
  "13653000-0000-4000-8000-000000000043",
);
const FEED_STARTS_AT: Date = new Date("2026-12-10T18:00:00.000Z");

type AnyFunction = (...args: Array<unknown>) => unknown;
type Episode = AlertEpisode | IncidentEpisode;
type RecordItem = Alert | Incident;
type GroupingRule = AlertGroupingRule | IncidentGroupingRule;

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

interface StoredEpisode {
  id: ObjectID;
  projectId: ObjectID;
  title: string;
  description: string | undefined;
  severityId: ObjectID;
  labels: Array<string>;
  isPrivate: boolean;
  onCallDutyPolicyIds: Array<string>;
  groupingRuleId: ObjectID | undefined;
  currentStateId: ObjectID;
  episodeNumber: number;
  createdAt: Date;
}

interface RuleConfig {
  privacySeverities?: Array<ObjectID>;
  privacyTitlePattern?: string;
  privacyDescriptionPattern?: string;
  ownerSeverities?: Array<ObjectID>;
  ownerTitlePattern?: string;
  ownerDescriptionPattern?: string;
  ownerTeamId?: ObjectID;
  minorOwnerTeamId?: ObjectID;
  labelSeverities?: Array<ObjectID>;
  labelTitlePattern?: string;
  labelDescriptionPattern?: string;
  labelIdToAdd?: ObjectID;
  minorLabelIdToAdd?: ObjectID;
  onCallSeverities?: Array<ObjectID>;
  onCallTitlePattern?: string;
  onCallDescriptionPattern?: string;
  onCallPolicyId?: ObjectID;
  onCallLabelMatchId?: ObjectID;
  onCallLabelPolicyId?: ObjectID;
  minorOnCallPolicyId?: ObjectID;
}

interface Kind {
  name: string;
  service: typeof AlertEpisodeService | typeof IncidentEpisodeService;
  lockKind: EpisodeMembershipLockKind;
  groupingEngine: unknown;
  groupingRuleService: unknown;
  recordService: unknown;
  memberService: unknown;
  feedService: unknown;
  feedCreateMethod: string;
  timelineService: unknown;
  privacyRuleService: unknown;
  ownerRuleService: unknown;
  labelRuleService: unknown;
  onCallRuleService: unknown;
  addMembersGroupedMethod: string;
  processMethod: string;
  groupingRuleIdField: "alertGroupingRuleId" | "incidentGroupingRuleId";
  severityIdField: "alertSeverityId" | "incidentSeverityId";
  stateIdField: "currentAlertStateId" | "currentIncidentStateId";
  memberRecordIdsKey: "alertIds" | "incidentIds";
  episodeIdKey: "alertEpisodeId" | "incidentEpisodeId";
  toModel: (stored: StoredEpisode) => Episode;
  newRecord: (data: {
    id: ObjectID;
    title: string;
    description?: string | undefined;
    severityId: ObjectID;
    createdAt: Date;
  }) => RecordItem;
  newWaitingGroupingRule: () => GroupingRule;
  makePrivacyRules: (config: RuleConfig) => Array<unknown>;
  makeOwnerRules: (config: RuleConfig) => Array<unknown>;
  makeLabelRules: (config: RuleConfig) => Array<unknown>;
  makeOnCallRules: (config: RuleConfig) => Array<unknown>;
}

function asStubbed(target: unknown): Record<string, AnyFunction> {
  return target as Record<string, AnyFunction>;
}

function asKeptByValkey(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value ?? null));
}

function makeLabel(id: ObjectID): Label {
  const label: Label = new Label();
  label.id = id;
  label.name = `Label ${id.toString().slice(-2)}`;
  return label;
}

function makePolicy(id: ObjectID): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.id = id;
  policy._id = id.toString();
  policy.name =
    id.toString() === DBA_POLICY_ID.toString()
      ? "DBA On-Call"
      : id.toString() === LABEL_ESCALATION_POLICY_ID.toString()
        ? "Escalation On-Call"
        : "Minor On-Call";
  return policy;
}

function makeTeam(id: ObjectID): Team {
  const team: Team = new Team();
  team.id = id;
  return team;
}

function makeAlertSeverity(id: ObjectID): AlertSeverity {
  const sev: AlertSeverity = new AlertSeverity();
  sev.id = id;
  return sev;
}

function makeIncidentSeverity(id: ObjectID): IncidentSeverity {
  const sev: IncidentSeverity = new IncidentSeverity();
  sev.id = id;
  return sev;
}

const ALERT_KIND: Kind = {
  name: "alert episode",
  service: AlertEpisodeService,
  lockKind: EpisodeMembershipLockKind.Alert,
  groupingEngine: AlertGroupingEngineService,
  groupingRuleService: AlertGroupingRuleService,
  recordService: AlertService,
  memberService: AlertEpisodeMemberService,
  feedService: AlertEpisodeFeedService,
  feedCreateMethod: "createAlertEpisodeFeedItem",
  timelineService: AlertEpisodeStateTimelineService,
  privacyRuleService: AlertEpisodePrivacyRuleService,
  ownerRuleService: AlertEpisodeOwnerRuleService,
  labelRuleService: AlertEpisodeLabelRuleService,
  onCallRuleService: AlertEpisodeOnCallRuleService,
  addMembersGroupedMethod: "addAlertsGroupedByRule",
  processMethod: "processAlert",
  groupingRuleIdField: "alertGroupingRuleId",
  severityIdField: "alertSeverityId",
  stateIdField: "currentAlertStateId",
  memberRecordIdsKey: "alertIds",
  episodeIdKey: "alertEpisodeId",
  toModel: (stored: StoredEpisode): AlertEpisode => {
    const episode: AlertEpisode = new AlertEpisode();
    episode.id = stored.id;
    episode.projectId = stored.projectId;
    episode.title = stored.title;
    if (stored.description !== undefined) {
      episode.description = stored.description;
    }
    episode.alertSeverityId = stored.severityId;
    episode.labels = stored.labels.map((id: string): Label => {
      return makeLabel(new ObjectID(id));
    });
    episode.isPrivate = stored.isPrivate;
    episode.onCallDutyPolicies = stored.onCallDutyPolicyIds.map(
      (id: string): OnCallDutyPolicy => {
        return makePolicy(new ObjectID(id));
      },
    );
    if (stored.groupingRuleId) {
      episode.alertGroupingRuleId = stored.groupingRuleId;
    }
    episode.currentAlertStateId = stored.currentStateId;
    episode.episodeNumber = stored.episodeNumber;
    episode.createdAt = stored.createdAt;
    return episode;
  },
  newRecord: (data: {
    id: ObjectID;
    title: string;
    description?: string | undefined;
    severityId: ObjectID;
    createdAt: Date;
  }): Alert => {
    const alert: Alert = new Alert();
    alert.id = data.id;
    alert.projectId = PROJECT_ID;
    alert.title = data.title;
    if (data.description !== undefined) {
      alert.description = data.description;
    }
    alert.alertSeverityId = data.severityId;
    alert.currentAlertStateId = STATE_ID;
    alert.createdAt = data.createdAt;
    return alert;
  },
  newWaitingGroupingRule: (): AlertGroupingRule => {
    const rule: AlertGroupingRule = new AlertGroupingRule();
    rule.id = GROUPING_RULE_ID;
    rule.projectId = PROJECT_ID;
    rule.name = "Wait for 3 alerts";
    rule.isEnabled = true;
    rule.priority = 1;
    rule.enableTimeWindow = true;
    rule.timeWindowMinutes = 60;
    rule.enableMinimumAlertCount = true;
    rule.minimumAlertCount = 3;
    rule.episodeTitleTemplate = "{{alertTitle}}";
    rule.episodeDescriptionTemplate = "{{alertDescription}}";
    return rule;
  },
  makePrivacyRules: (config: RuleConfig): Array<AlertEpisodePrivacyRule> => {
    const rules: Array<AlertEpisodePrivacyRule> = [];
    if (
      config.privacySeverities ||
      config.privacyTitlePattern ||
      config.privacyDescriptionPattern
    ) {
      const rule: AlertEpisodePrivacyRule = new AlertEpisodePrivacyRule();
      rule.id = ObjectID.generate();
      rule.name = "Privacy rule";
      if (config.privacySeverities) {
        rule.alertSeverities = config.privacySeverities.map(makeAlertSeverity);
      }
      if (config.privacyTitlePattern) {
        rule.episodeTitlePattern = config.privacyTitlePattern;
      }
      if (config.privacyDescriptionPattern) {
        rule.episodeDescriptionPattern = config.privacyDescriptionPattern;
      }
      rules.push(rule);
    }
    return rules;
  },
  makeOwnerRules: (config: RuleConfig): Array<AlertEpisodeOwnerRule> => {
    const rules: Array<AlertEpisodeOwnerRule> = [];
    if (config.ownerTeamId) {
      const rule: AlertEpisodeOwnerRule = new AlertEpisodeOwnerRule();
      rule.id = ObjectID.generate();
      rule.name = "Critical owner rule";
      if (config.ownerSeverities) {
        rule.alertSeverities = config.ownerSeverities.map(makeAlertSeverity);
      }
      if (config.ownerTitlePattern) {
        rule.episodeTitlePattern = config.ownerTitlePattern;
      }
      if (config.ownerDescriptionPattern) {
        rule.episodeDescriptionPattern = config.ownerDescriptionPattern;
      }
      rule.ownerTeams = [makeTeam(config.ownerTeamId)];
      rule.notifyOwners = true;
      rules.push(rule);
    }
    if (config.minorOwnerTeamId) {
      const minorRule: AlertEpisodeOwnerRule = new AlertEpisodeOwnerRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor owner rule";
      minorRule.alertSeverities = [makeAlertSeverity(MINOR_SEVERITY_ID)];
      minorRule.ownerTeams = [makeTeam(config.minorOwnerTeamId)];
      minorRule.notifyOwners = true;
      rules.push(minorRule);
    }
    return rules;
  },
  makeLabelRules: (config: RuleConfig): Array<AlertEpisodeLabelRule> => {
    const rules: Array<AlertEpisodeLabelRule> = [];
    if (config.labelIdToAdd) {
      const rule: AlertEpisodeLabelRule = new AlertEpisodeLabelRule();
      rule.id = ObjectID.generate();
      rule.name = "Critical label rule";
      if (config.labelSeverities) {
        rule.alertSeverities = config.labelSeverities.map(makeAlertSeverity);
      }
      if (config.labelTitlePattern) {
        rule.episodeTitlePattern = config.labelTitlePattern;
      }
      if (config.labelDescriptionPattern) {
        rule.episodeDescriptionPattern = config.labelDescriptionPattern;
      }
      rule.labelsToAdd = [makeLabel(config.labelIdToAdd)];
      rules.push(rule);
    }
    if (config.minorLabelIdToAdd) {
      const minorRule: AlertEpisodeLabelRule = new AlertEpisodeLabelRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor label rule";
      minorRule.alertSeverities = [makeAlertSeverity(MINOR_SEVERITY_ID)];
      minorRule.labelsToAdd = [makeLabel(config.minorLabelIdToAdd)];
      rules.push(minorRule);
    }
    return rules;
  },
  makeOnCallRules: (config: RuleConfig): Array<AlertEpisodeOnCallRule> => {
    const rules: Array<AlertEpisodeOnCallRule> = [];
    if (config.onCallPolicyId) {
      const rule: AlertEpisodeOnCallRule = new AlertEpisodeOnCallRule();
      rule.id = ObjectID.generate();
      rule.name = "DBA Critical on-call rule";
      if (config.onCallSeverities) {
        rule.alertSeverities = config.onCallSeverities.map(makeAlertSeverity);
      }
      if (config.onCallTitlePattern) {
        rule.episodeTitlePattern = config.onCallTitlePattern;
      }
      if (config.onCallDescriptionPattern) {
        rule.episodeDescriptionPattern = config.onCallDescriptionPattern;
      }
      rule.onCallDutyPolicies = [makePolicy(config.onCallPolicyId)];
      rules.push(rule);
    }
    if (config.onCallLabelMatchId && config.onCallLabelPolicyId) {
      const labelRule: AlertEpisodeOnCallRule = new AlertEpisodeOnCallRule();
      labelRule.id = ObjectID.generate();
      labelRule.name = "Escalation label on-call rule";
      labelRule.episodeLabels = [makeLabel(config.onCallLabelMatchId)];
      labelRule.onCallDutyPolicies = [makePolicy(config.onCallLabelPolicyId)];
      rules.push(labelRule);
    }
    if (config.minorOnCallPolicyId) {
      const minorRule: AlertEpisodeOnCallRule = new AlertEpisodeOnCallRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor on-call rule";
      minorRule.alertSeverities = [makeAlertSeverity(MINOR_SEVERITY_ID)];
      minorRule.onCallDutyPolicies = [makePolicy(config.minorOnCallPolicyId)];
      rules.push(minorRule);
    }
    return rules;
  },
};

const INCIDENT_KIND: Kind = {
  name: "incident episode",
  service: IncidentEpisodeService,
  lockKind: EpisodeMembershipLockKind.Incident,
  groupingEngine: IncidentGroupingEngineService,
  groupingRuleService: IncidentGroupingRuleService,
  recordService: IncidentService,
  memberService: IncidentEpisodeMemberService,
  feedService: IncidentEpisodeFeedService,
  feedCreateMethod: "createIncidentEpisodeFeedItem",
  timelineService: IncidentEpisodeStateTimelineService,
  privacyRuleService: IncidentEpisodePrivacyRuleService,
  ownerRuleService: IncidentEpisodeOwnerRuleService,
  labelRuleService: IncidentEpisodeLabelRuleService,
  onCallRuleService: IncidentEpisodeOnCallRuleService,
  addMembersGroupedMethod: "addIncidentsGroupedByRule",
  processMethod: "processIncident",
  groupingRuleIdField: "incidentGroupingRuleId",
  severityIdField: "incidentSeverityId",
  stateIdField: "currentIncidentStateId",
  memberRecordIdsKey: "incidentIds",
  episodeIdKey: "incidentEpisodeId",
  toModel: (stored: StoredEpisode): IncidentEpisode => {
    const episode: IncidentEpisode = new IncidentEpisode();
    episode.id = stored.id;
    episode.projectId = stored.projectId;
    episode.title = stored.title;
    if (stored.description !== undefined) {
      episode.description = stored.description;
    }
    episode.incidentSeverityId = stored.severityId;
    episode.labels = stored.labels.map((id: string): Label => {
      return makeLabel(new ObjectID(id));
    });
    episode.isPrivate = stored.isPrivate;
    episode.onCallDutyPolicies = stored.onCallDutyPolicyIds.map(
      (id: string): OnCallDutyPolicy => {
        return makePolicy(new ObjectID(id));
      },
    );
    if (stored.groupingRuleId) {
      episode.incidentGroupingRuleId = stored.groupingRuleId;
    }
    episode.currentIncidentStateId = stored.currentStateId;
    episode.episodeNumber = stored.episodeNumber;
    episode.createdAt = stored.createdAt;
    return episode;
  },
  newRecord: (data: {
    id: ObjectID;
    title: string;
    description?: string | undefined;
    severityId: ObjectID;
    createdAt: Date;
  }): Incident => {
    const incident: Incident = new Incident();
    incident.id = data.id;
    incident.projectId = PROJECT_ID;
    incident.title = data.title;
    if (data.description !== undefined) {
      incident.description = data.description;
    }
    incident.incidentSeverityId = data.severityId;
    incident.currentIncidentStateId = STATE_ID;
    incident.createdAt = data.createdAt;
    return incident;
  },
  newWaitingGroupingRule: (): IncidentGroupingRule => {
    const rule: IncidentGroupingRule = new IncidentGroupingRule();
    rule.id = GROUPING_RULE_ID;
    rule.projectId = PROJECT_ID;
    rule.name = "Wait for 3 incidents";
    rule.isEnabled = true;
    rule.priority = 1;
    rule.enableTimeWindow = true;
    rule.timeWindowMinutes = 60;
    rule.enableMinimumIncidentCount = true;
    rule.minimumIncidentCount = 3;
    rule.episodeTitleTemplate = "{{incidentTitle}}";
    rule.episodeDescriptionTemplate = "{{incidentDescription}}";
    return rule;
  },
  makePrivacyRules: (config: RuleConfig): Array<IncidentEpisodePrivacyRule> => {
    const rules: Array<IncidentEpisodePrivacyRule> = [];
    if (
      config.privacySeverities ||
      config.privacyTitlePattern ||
      config.privacyDescriptionPattern
    ) {
      const rule: IncidentEpisodePrivacyRule = new IncidentEpisodePrivacyRule();
      rule.id = ObjectID.generate();
      rule.name = "Privacy rule";
      if (config.privacySeverities) {
        rule.incidentSeverities =
          config.privacySeverities.map(makeIncidentSeverity);
      }
      if (config.privacyTitlePattern) {
        rule.episodeTitlePattern = config.privacyTitlePattern;
      }
      if (config.privacyDescriptionPattern) {
        rule.episodeDescriptionPattern = config.privacyDescriptionPattern;
      }
      rules.push(rule);
    }
    return rules;
  },
  makeOwnerRules: (config: RuleConfig): Array<IncidentEpisodeOwnerRule> => {
    const rules: Array<IncidentEpisodeOwnerRule> = [];
    if (config.ownerTeamId) {
      const rule: IncidentEpisodeOwnerRule = new IncidentEpisodeOwnerRule();
      rule.id = ObjectID.generate();
      rule.name = "Critical owner rule";
      if (config.ownerSeverities) {
        rule.incidentSeverities =
          config.ownerSeverities.map(makeIncidentSeverity);
      }
      if (config.ownerTitlePattern) {
        rule.episodeTitlePattern = config.ownerTitlePattern;
      }
      if (config.ownerDescriptionPattern) {
        rule.episodeDescriptionPattern = config.ownerDescriptionPattern;
      }
      rule.ownerTeams = [makeTeam(config.ownerTeamId)];
      rule.notifyOwners = true;
      rules.push(rule);
    }
    if (config.minorOwnerTeamId) {
      const minorRule: IncidentEpisodeOwnerRule =
        new IncidentEpisodeOwnerRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor owner rule";
      minorRule.incidentSeverities = [makeIncidentSeverity(MINOR_SEVERITY_ID)];
      minorRule.ownerTeams = [makeTeam(config.minorOwnerTeamId)];
      minorRule.notifyOwners = true;
      rules.push(minorRule);
    }
    return rules;
  },
  makeLabelRules: (config: RuleConfig): Array<IncidentEpisodeLabelRule> => {
    const rules: Array<IncidentEpisodeLabelRule> = [];
    if (config.labelIdToAdd) {
      const rule: IncidentEpisodeLabelRule = new IncidentEpisodeLabelRule();
      rule.id = ObjectID.generate();
      rule.name = "Critical label rule";
      if (config.labelSeverities) {
        rule.incidentSeverities =
          config.labelSeverities.map(makeIncidentSeverity);
      }
      if (config.labelTitlePattern) {
        rule.episodeTitlePattern = config.labelTitlePattern;
      }
      if (config.labelDescriptionPattern) {
        rule.episodeDescriptionPattern = config.labelDescriptionPattern;
      }
      rule.labelsToAdd = [makeLabel(config.labelIdToAdd)];
      rules.push(rule);
    }
    if (config.minorLabelIdToAdd) {
      const minorRule: IncidentEpisodeLabelRule =
        new IncidentEpisodeLabelRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor label rule";
      minorRule.incidentSeverities = [makeIncidentSeverity(MINOR_SEVERITY_ID)];
      minorRule.labelsToAdd = [makeLabel(config.minorLabelIdToAdd)];
      rules.push(minorRule);
    }
    return rules;
  },
  makeOnCallRules: (config: RuleConfig): Array<IncidentEpisodeOnCallRule> => {
    const rules: Array<IncidentEpisodeOnCallRule> = [];
    if (config.onCallPolicyId) {
      const rule: IncidentEpisodeOnCallRule = new IncidentEpisodeOnCallRule();
      rule.id = ObjectID.generate();
      rule.name = "DBA Critical on-call rule";
      if (config.onCallSeverities) {
        rule.incidentSeverities =
          config.onCallSeverities.map(makeIncidentSeverity);
      }
      if (config.onCallTitlePattern) {
        rule.episodeTitlePattern = config.onCallTitlePattern;
      }
      if (config.onCallDescriptionPattern) {
        rule.episodeDescriptionPattern = config.onCallDescriptionPattern;
      }
      rule.onCallDutyPolicies = [makePolicy(config.onCallPolicyId)];
      rules.push(rule);
    }
    if (config.onCallLabelMatchId && config.onCallLabelPolicyId) {
      const labelRule: IncidentEpisodeOnCallRule =
        new IncidentEpisodeOnCallRule();
      labelRule.id = ObjectID.generate();
      labelRule.name = "Escalation label on-call rule";
      labelRule.episodeLabels = [makeLabel(config.onCallLabelMatchId)];
      labelRule.onCallDutyPolicies = [makePolicy(config.onCallLabelPolicyId)];
      rules.push(labelRule);
    }
    if (config.minorOnCallPolicyId) {
      const minorRule: IncidentEpisodeOnCallRule =
        new IncidentEpisodeOnCallRule();
      minorRule.id = ObjectID.generate();
      minorRule.name = "Minor on-call rule";
      minorRule.incidentSeverities = [makeIncidentSeverity(MINOR_SEVERITY_ID)];
      minorRule.onCallDutyPolicies = [makePolicy(config.minorOnCallPolicyId)];
      rules.push(minorRule);
    }
    return rules;
  },
};

describe.each([ALERT_KIND, INCIDENT_KIND])(
  "$name: rules match on raised severity and renamed texts (#13653)",
  (kind: Kind) => {
    let locks: InMemoryLocks;
    let storedEpisode: StoredEpisode | null;
    let ruleConfig: RuleConfig;
    let addedOwnerTeamIds: Array<string>;
    let pagedPolicyIds: Array<string>;
    let executionLogs: Array<string>;
    let feedEntries: Array<{ eventType: unknown; markdown: string }>;
    let channelsOpenedWithPrivate: Array<boolean>;
    let createdFeedTitles: Array<string>;
    let firstStateChanges: number;
    let claimedStart: boolean;
    let job: FakeJob;
    let queueEnabled: boolean;
    let failEpisodeReadCount: number;
    let failFanOutPolicyReadCount: number;
    let heldReleasedCount: number;
    let heldHandedOverCount: number;

    function standInQueue(): void {
      job = {
        name: "",
        data: {},
        progress: 0,
        opts: { attempts: 3 },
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

      jest.spyOn(Redis, "getClient").mockImplementation((() => {
        return queueEnabled ? ({} as ClientType) : null;
      }) as never);
      jest.spyOn(Redis, "isConnected").mockImplementation(() => {
        return queueEnabled;
      });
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

    function standInWorld(): void {
      locks = new InMemoryLocks();
      locks.install();

      standInQueue();

      // In-memory episode reads and writes.
      jest
        .spyOn(asStubbed(kind.service), "findOneById")
        .mockImplementation((async (arg?: {
          select?: JSONObject;
        }): Promise<Episode | null> => {
          const selectKeys: Array<string> = Object.keys(arg?.select || {});
          const isFanOutPolicyRead: boolean =
            selectKeys.length === 1 && selectKeys[0] === "onCallDutyPolicies";

          if (isFanOutPolicyRead && failFanOutPolicyReadCount > 0) {
            failFanOutPolicyReadCount--;
            throw new Error("Transient fan-out read failure");
          }

          if (!isFanOutPolicyRead && failEpisodeReadCount > 0) {
            failEpisodeReadCount--;
            throw new Error("The database is gone");
          }

          return storedEpisode ? kind.toModel(storedEpisode) : null;
        }) as never);

      jest
        .spyOn(asStubbed(kind.service), "updateOneById")
        .mockImplementation((async (
          updateById: UpdateByID<Episode>,
        ): Promise<number> => {
          if (!storedEpisode) {
            return 0;
          }
          const data: Record<string, unknown> =
            updateById.data as unknown as Record<string, unknown>;
          if ("isPrivate" in data && typeof data["isPrivate"] === "boolean") {
            storedEpisode.isPrivate = data["isPrivate"];
          }
          if ("title" in data && typeof data["title"] === "string") {
            storedEpisode.title = data["title"];
          }
          if ("description" in data) {
            storedEpisode.description =
              (data["description"] as string | null) ?? undefined;
          }
          if (kind.severityIdField in data && data[kind.severityIdField]) {
            storedEpisode.severityId = data[kind.severityIdField] as ObjectID;
          }
          return 1;
        }) as never);

      jest
        .spyOn(asStubbed(kind.service), "deleteOneById")
        .mockImplementation(async (): Promise<number> => {
          storedEpisode = null;
          return 1;
        });

      // Relation insert for On-Call Rule Engine join rows.
      jest.spyOn(asStubbed(kind.service), "getRepository").mockReturnValue({
        createQueryBuilder: () => {
          return {
            relation: () => {
              return {
                of: () => {
                  return {
                    add: async (ids: Array<string>): Promise<void> => {
                      if (!storedEpisode) {
                        return;
                      }
                      for (const id of ids) {
                        if (!storedEpisode.onCallDutyPolicyIds.includes(id)) {
                          storedEpisode.onCallDutyPolicyIds.push(id);
                        }
                      }
                    },
                  };
                },
              };
            },
          };
        },
      } as never);

      // Privacy, Owner, Label, and On-Call rule reads (all 4 REAL engines run).
      jest
        .spyOn(asStubbed(kind.privacyRuleService), "findBy")
        .mockImplementation(async () => {
          return kind.makePrivacyRules(ruleConfig);
        });
      jest
        .spyOn(asStubbed(kind.ownerRuleService), "findBy")
        .mockImplementation(async () => {
          return kind.makeOwnerRules(ruleConfig);
        });
      jest
        .spyOn(asStubbed(kind.labelRuleService), "findBy")
        .mockImplementation(async () => {
          return kind.makeLabelRules(ruleConfig);
        });
      jest
        .spyOn(asStubbed(kind.onCallRuleService), "findBy")
        .mockImplementation(async () => {
          return kind.makeOnCallRules(ruleConfig);
        });

      // Rule engine DB helpers.
      jest
        .spyOn(OwnerRuleAssignment, "getOwnersNotYetAssigned")
        .mockImplementation((async (data: {
          userIds: Array<string>;
          teamIds: Array<string>;
        }): Promise<OwnersToAssign> => {
          return {
            userIds: data.userIds.map((id: string) => {
              return new ObjectID(id);
            }),
            teamIds: data.teamIds
              .filter((id: string) => {
                return !addedOwnerTeamIds.includes(id);
              })
              .map((id: string) => {
                return new ObjectID(id);
              }),
          };
        }) as never);
      jest
        .spyOn(OwnerRuleAssignment, "addOwnersPickedOnCreate")
        .mockResolvedValue(OwnerRuleAssignment.noOwnersAdded());
      jest
        .spyOn(OwnerRuleFeed, "readOutcome")
        .mockResolvedValue(mdText`Added owners.`);

      jest
        .spyOn(asStubbed(kind.service), "addOwners")
        .mockImplementation((async (
          ...args: Array<unknown>
        ): Promise<OwnersAdded> => {
          const teamIds: Array<ObjectID> =
            typeof args[0] === "object" &&
            args[0] !== null &&
            "teamIds" in (args[0] as Record<string, unknown>)
              ? (args[0] as { teamIds?: Array<ObjectID> }).teamIds ?? []
              : (args[3] as Array<ObjectID> | undefined) ?? [];

          for (const teamId of teamIds) {
            if (!addedOwnerTeamIds.includes(teamId.toString())) {
              addedOwnerTeamIds.push(teamId.toString());
            }
          }

          return {
            userIds: [],
            teamIds: teamIds,
            notAdded: [],
          };
        }) as never);

      jest
        .spyOn(RuleRecordScope, "keepIdsInProject")
        .mockImplementation((async (data: {
          ids: Array<string>;
        }): Promise<Array<string>> => {
          return data.ids;
        }) as never);
      jest
        .spyOn(RuleRecordScope, "keepRecordsInProject")
        .mockImplementation((async (data: {
          records?: Array<unknown>;
        }): Promise<Array<unknown>> => {
          return data.records || [];
        }) as never);
      jest.spyOn(RuleAddedLabels, "add").mockImplementation((async (data: {
        labelIds: Array<string>;
      }): Promise<void> => {
        if (!storedEpisode) {
          return;
        }
        for (const labelId of data.labelIds) {
          if (!storedEpisode.labels.includes(labelId)) {
            storedEpisode.labels.push(labelId);
          }
        }
      }) as never);
      jest.spyOn(LabelService, "findBy").mockImplementation((async () => {
        return [makeLabel(CRITICAL_LABEL_ID), makeLabel(MINOR_LABEL_ID)];
      }) as never);

      jest
        .spyOn(HolidayService, "getHolidaysOfRules")
        .mockResolvedValue(new Map());
      jest
        .spyOn(OnCallRulePolicyScope, "keepPoliciesInProject")
        .mockResolvedValue(undefined);
      jest
        .spyOn(OnCallDutyPolicyService, "findBy")
        .mockImplementation((async () => {
          return [
            makePolicy(DBA_POLICY_ID),
            makePolicy(LABEL_ESCALATION_POLICY_ID),
            makePolicy(MINOR_POLICY_ID),
          ];
        }) as never);

      // Paging fan-out DB boundaries (real executeEpisodeOnCallDutyPoliciesAsync runs).
      jest
        .spyOn(asStubbed(kind.service), "claimOnCallPoliciesStart")
        .mockImplementation(async (): Promise<boolean> => {
          if (claimedStart) {
            return false;
          }
          claimedStart = true;
          return true;
        });
      jest
        .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
        .mockImplementation((async () => {
          return executionLogs.map((policyId: string) => {
            const log: OnCallDutyPolicyExecutionLog =
              new OnCallDutyPolicyExecutionLog();
            log.onCallDutyPolicyId = new ObjectID(policyId);
            return log;
          });
        }) as never);
      jest
        .spyOn(OnCallDutyPolicyService, "executePolicy")
        .mockImplementation((async (policyId: ObjectID): Promise<void> => {
          pagedPolicyIds.push(policyId.toString());
          executionLogs.push(policyId.toString());
        }) as never);
      jest
        .spyOn(OnCallObserverPaging, "pagePolicies")
        .mockResolvedValue([] as never);
      jest
        .spyOn(OnCallPoliciesExecutedEntry, "hasFeedItem")
        .mockImplementation(async (): Promise<boolean> => {
          return feedEntries.some(
            (entry: { eventType: unknown; markdown: string }): boolean => {
              return entry.markdown.includes("On-Call Policy Executed");
            },
          );
        });

      // Feed, state timeline, workspace stand-ins.
      jest
        .spyOn(asStubbed(kind.feedService), kind.feedCreateMethod)
        .mockImplementation((async (data: {
          alertEpisodeFeedEventType?: unknown;
          incidentEpisodeFeedEventType?: unknown;
          feedInfoInMarkdown: string;
        }): Promise<void> => {
          feedEntries.push({
            eventType:
              data.alertEpisodeFeedEventType ||
              data.incidentEpisodeFeedEventType,
            markdown: data.feedInfoInMarkdown,
          });
        }) as never);
      jest
        .spyOn(asStubbed(kind.service), "changeEpisodeState")
        .mockImplementation(async (): Promise<void> => {
          firstStateChanges++;
        });
      jest
        .spyOn(asStubbed(kind.timelineService), "countBy")
        .mockImplementation(async (): Promise<PositiveNumber> => {
          return new PositiveNumber(firstStateChanges);
        });
      jest
        .spyOn(asStubbed(kind.service), "isEpisodeResolved")
        .mockResolvedValue(false as never);
      jest
        .spyOn(asStubbed(kind.service), "handleEpisodeWorkspaceOperationsAsync")
        .mockImplementation((async (ep: Episode): Promise<Array<never>> => {
          channelsOpenedWithPrivate.push(ep.isPrivate === true);
          return [];
        }) as never);
      jest
        .spyOn(asStubbed(kind.service), "createEpisodeCreatedFeed")
        .mockImplementation((async (ep: Episode): Promise<void> => {
          createdFeedTitles.push(ep.title || "");
        }) as never);
      jest
        .spyOn(ChannelMembersNotAddedNotice, "noteAll")
        .mockResolvedValue(undefined);
      jest
        .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
        .mockResolvedValue(undefined);
      jest
        .spyOn(WorkspaceCreatedMessageFirst, "hold")
        .mockResolvedValue(undefined);
      jest
        .spyOn(WorkspaceCreatedMessageFirst, "handOver")
        .mockImplementation(async (): Promise<void> => {
          heldHandedOverCount++;
        });
      jest
        .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
        .mockImplementation(async (): Promise<void> => {
          heldReleasedCount++;
        });
    }

    function invokeOnCreateSuccess(episode: Episode): Promise<Episode> {
      const onCreate: OnCreate<Episode> = {
        createBy: {
          data: episode,
          props: { isRoot: true },
          miscDataProps: {},
        },
        carryForward: {
          startingStage: StartingStage.Open,
          feedStartsAt: FEED_STARTS_AT,
        },
      } as OnCreate<Episode>;

      return (
        asStubbed(kind.service)["onCreateSuccess"]!.bind(kind.service) as (
          hookInput: OnCreate<Episode>,
          item: Episode,
        ) => Promise<Episode>
      )(onCreate, episode);
    }

    async function runFollowUpJob(): Promise<number> {
      for (let attempt: number = 0; attempt < job.opts.attempts; attempt++) {
        job.attemptsMade = attempt;
        try {
          await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
          return attempt + 1;
        } catch {
          // BullMQ retries on backoff.
        }
      }
      return job.opts.attempts + 1;
    }

    beforeEach(() => {
      storedEpisode = null;
      ruleConfig = {
        privacySeverities: [CRITICAL_SEVERITY_ID],
        ownerSeverities: [CRITICAL_SEVERITY_ID],
        ownerTeamId: DBA_TEAM_ID,
        minorOwnerTeamId: MINOR_TEAM_ID,
        labelSeverities: [CRITICAL_SEVERITY_ID],
        labelIdToAdd: CRITICAL_LABEL_ID,
        minorLabelIdToAdd: MINOR_LABEL_ID,
        onCallSeverities: [CRITICAL_SEVERITY_ID],
        onCallPolicyId: DBA_POLICY_ID,
        onCallLabelMatchId: CRITICAL_LABEL_ID,
        onCallLabelPolicyId: LABEL_ESCALATION_POLICY_ID,
        minorOnCallPolicyId: MINOR_POLICY_ID,
      };
      addedOwnerTeamIds = [];
      pagedPolicyIds = [];
      executionLogs = [];
      feedEntries = [];
      channelsOpenedWithPrivate = [];
      createdFeedTitles = [];
      firstStateChanges = 0;
      claimedStart = false;
      queueEnabled = true;
      failEpisodeReadCount = 0;
      failFanOutPolicyReadCount = 0;
      heldReleasedCount = 0;
      heldHandedOverCount = 0;

      standInWorld();
    });

    afterEach(async () => {
      await CreateChainsInFlight.waitForAll(5000);
      jest.restoreAllMocks();
    });

    test("REGRESSION: waiting grouping rule opens with Minor and founding Critical raises severity - all 4 rule engines match Critical without deadlocking on EpisodeMembershipLock", async () => {
      const rule: GroupingRule = kind.newWaitingGroupingRule();

      const nowMs: number = Date.now();
      const minorRecord: RecordItem = kind.newRecord({
        id: new ObjectID("13653000-0000-4000-8000-000000000101"),
        title: "Minor lag",
        description: "Minor lag description",
        severityId: MINOR_SEVERITY_ID,
        createdAt: new Date(nowMs - 2 * 60 * 1000),
      });
      const criticalRecord: RecordItem = kind.newRecord({
        id: new ObjectID("13653000-0000-4000-8000-000000000102"),
        title: "Primary DB down",
        description: "Primary DB unreachable",
        severityId: CRITICAL_SEVERITY_ID,
        createdAt: new Date(nowMs - 60 * 1000),
      });
      const majorRecord: RecordItem = kind.newRecord({
        id: new ObjectID("13653000-0000-4000-8000-000000000103"),
        title: "Read replica degraded",
        description: "Read replica slow",
        severityId: MAJOR_SEVERITY_ID,
        createdAt: new Date(nowMs),
      });

      // Stand in grouping rule lookup & waiting records lookup.
      jest
        .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
        .mockResolvedValue([STATE_ID]);
      jest
        .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
        .mockResolvedValue([STATE_ID]);
      jest
        .spyOn(RuleSetCache, "findEnabledRules")
        .mockResolvedValue([rule] as never);
      jest
        .spyOn(asStubbed(kind.groupingRuleService), "findBy")
        .mockResolvedValue([rule] as never);
      jest
        .spyOn(asStubbed(kind.service), "findOneBy")
        .mockResolvedValue(null as never);
      jest
        .spyOn(asStubbed(kind.memberService), "findOneBy")
        .mockResolvedValue(null as never);
      jest
        .spyOn(asStubbed(kind.recordService), "findBy")
        .mockResolvedValue([criticalRecord, minorRecord] as never);
      jest
        .spyOn(asStubbed(kind.recordService), "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      // Stand in episode create: inserts initial Minor row AND runs the REAL onCreateSuccess while EpisodeMembershipLock is STILL HELD!
      let createdEpisodeId: ObjectID | null = null;
      let onCreateReturnedWhileLockHeld: boolean = false;

      jest.spyOn(asStubbed(kind.service), "create").mockImplementation((async (
        createBy: CreateBy<Episode>,
      ): Promise<Episode> => {
        const data: Episode = createBy.data;
        const episodeId: ObjectID = data.id || ObjectID.generate();
        createdEpisodeId = episodeId;
        data.id = episodeId;
        (data as unknown as Record<string, unknown>)[kind.stateIdField] =
          STATE_ID;
        data.episodeNumber = 1;
        data.createdAt = FEED_STARTS_AT;

        storedEpisode = {
          id: episodeId,
          projectId: PROJECT_ID,
          title: data.title || "",
          description: data.description,
          severityId: (data as unknown as Record<string, unknown>)[
            kind.severityIdField
          ] as ObjectID,
          labels: [],
          isPrivate: false,
          onCallDutyPolicyIds: [],
          groupingRuleId: (data as unknown as Record<string, unknown>)[
            kind.groupingRuleIdField
          ] as ObjectID | undefined,
          currentStateId: STATE_ID,
          episodeNumber: 1,
          createdAt: FEED_STARTS_AT,
        };

        const created: Episode = await invokeOnCreateSuccess(data);

        // Prove onCreateSuccess returned while the grouping engine STILL holds EpisodeMembershipLock!
        onCreateReturnedWhileLockHeld = locks.isHeld(
          episodeId.toString(),
          EpisodeMembershipLock.getNamespace(kind.lockKind),
        );

        return created;
      }) as never);

      // Stand in founding batch add: raises storedEpisode severity to Critical while lock is held!
      jest
        .spyOn(asStubbed(kind.memberService), kind.addMembersGroupedMethod)
        .mockImplementation((async (data: Record<string, unknown>) => {
          const ids: Array<ObjectID> = data[
            kind.memberRecordIdsKey
          ] as Array<ObjectID>;
          if (storedEpisode) {
            storedEpisode.severityId = CRITICAL_SEVERITY_ID;
          }
          return ids;
        }) as never);

      // Run the REAL grouping engine end-to-end!
      await (
        asStubbed(kind.groupingEngine)[kind.processMethod]!.bind(
          kind.groupingEngine,
        ) as (record: RecordItem) => Promise<unknown>
      )(majorRecord);

      expect(createdEpisodeId).not.toBeNull();
      expect(onCreateReturnedWhileLockHeld).toBe(true);

      // Wait for the episode's create chain (which waited on EpisodeMembershipLock!) to complete.
      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      // Verify all 4 rule engines matched the raised Critical severity (and NOT Minor)!
      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );

      // Verify EpisodeMembershipLock serialized the create chain behind the grouping engine.
      const lockLabel: string = `${EpisodeMembershipLock.getNamespace(kind.lockKind)}/${createdEpisodeId!.toString()}`;
      const lockEvents: Array<string> = locks.events.filter(
        (event: string): boolean => {
          return event.endsWith(lockLabel);
        },
      );
      expect(lockEvents[0]).toBe(`lock:${lockLabel}`);
      expect(lockEvents).toContain(`release:${lockLabel}`);
      // Rules read after grouping engine released the lock.
      expect(lockEvents.indexOf(`release:${lockLabel}`)).toBeLessThan(
        lockEvents.lastIndexOf(`lock:${lockLabel}`),
      );
    });

    test("REGRESSION: renamed episode (#13624) - all 4 rule engines match the renamed title and description, not the stale opening record's", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      // Rules match ONLY the renamed title/description (not the opening alert's stale title/description).
      ruleConfig = {
        privacyTitlePattern: "Database pool exhausted",
        ownerDescriptionPattern: "Connection limit reached",
        ownerTeamId: DBA_TEAM_ID,
        labelTitlePattern: "Database pool exhausted",
        labelIdToAdd: CRITICAL_LABEL_ID,
        onCallDescriptionPattern: "Connection limit reached",
        onCallPolicyId: DBA_POLICY_ID,
      };

      // Episode initially opened with the oldest waiting record (which went into another episode meanwhile).
      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Stale opening title",
        description: "Stale opening description",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 7,
        createdAt: FEED_STARTS_AT,
      };

      const staleInMemory: Episode = kind.toModel(storedEpisode);
      queueEnabled = false; // Run followUpCreated here to also check Episode Created title!

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          // onCreateSuccess returns immediately without deadlocking on the held lock.
          await invokeOnCreateSuccess(staleInMemory);

          // Grouping rule adds founding records and renames the episode (#13624) before releasing the lock.
          storedEpisode!.title = "Database pool exhausted";
          storedEpisode!.description = "Connection limit reached";
          storedEpisode!.severityId = CRITICAL_SEVERITY_ID;
        },
      });

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds).toEqual([DBA_POLICY_ID.toString()]);
      // Even Episode Created and workspace channel setup saw the renamed title and privacy!
      expect(channelsOpenedWithPrivate).toEqual([true]);
      expect(createdFeedTitles).toEqual(["Database pool exhausted"]);
    });

    test("REGRESSION: cleared description on rename (#13624) does not match a rule on the stale opening description", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      ruleConfig = {
        privacyDescriptionPattern: "Sensitive opening description",
        onCallDescriptionPattern: "Sensitive opening description",
        onCallPolicyId: DBA_POLICY_ID,
      };

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Opening title",
        description: "Sensitive opening description",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 8,
        createdAt: FEED_STARTS_AT,
      };

      const staleInMemory: Episode = kind.toModel(storedEpisode);

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await invokeOnCreateSuccess(staleInMemory);
          // Rename clears description to undefined (NULL in DB).
          storedEpisode!.description = undefined;
        },
      });

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      expect(storedEpisode!.isPrivate).toBe(false);
      expect(pagedPolicyIds).toEqual([]);
    });

    test("REGRESSION: follow-up job take-over waits on EpisodeMembershipLock and matches all 4 rules identically on raised Critical severity and renamed title", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      ruleConfig = {
        privacySeverities: [CRITICAL_SEVERITY_ID],
        ownerSeverities: [CRITICAL_SEVERITY_ID],
        ownerTitlePattern: "Database pool exhausted",
        ownerTeamId: DBA_TEAM_ID,
        labelSeverities: [CRITICAL_SEVERITY_ID],
        labelIdToAdd: CRITICAL_LABEL_ID,
        onCallSeverities: [CRITICAL_SEVERITY_ID],
        onCallPolicyId: DBA_POLICY_ID,
        onCallLabelMatchId: CRITICAL_LABEL_ID,
        onCallLabelPolicyId: LABEL_ESCALATION_POLICY_ID,
        minorOnCallPolicyId: MINOR_POLICY_ID,
      };

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Stale opening title",
        description: "Stale opening description",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 9,
        createdAt: FEED_STARTS_AT,
      };

      // Simulate a take-over job starting while the grouping rule is STILL holding EpisodeMembershipLock!
      let releaseRule: () => void = (): void => {};
      const ruleHeld: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseRule = resolve;
        },
      );

      const ruleRun: Promise<void> = EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await ruleHeld;
          storedEpisode!.title = "Database pool exhausted";
          storedEpisode!.severityId = CRITICAL_SEVERITY_ID;
        },
      });

      job.name = "RecordCreatedFollowUp";
      job.data = {
        recordType: kind === ALERT_KIND ? "AlertEpisode" : "IncidentEpisode",
        recordId: episodeId.toString(),
        projectId: PROJECT_ID.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
        context: {
          startingStage: StartingStage.Open,
          feedStartsAt: FEED_STARTS_AT.toISOString(),
          memberIds: [],
          ownerUserIds: [],
          ownerTeamIds: [],
        },
      };

      const takeOverPromise: Promise<number> = runFollowUpJob();

      // Let the job reach EpisodeMembershipLock and wait.
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 20);
      });

      // Nothing matched or paged yet while the grouping rule holds the lock!
      expect(storedEpisode!.isPrivate).toBe(false);
      expect(addedOwnerTeamIds).toEqual([]);
      expect(pagedPolicyIds).toEqual([]);

      releaseRule();
      await ruleRun;
      expect(await takeOverPromise).toBe(1);

      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );
      expect(channelsOpenedWithPrivate).toEqual([true]);
      expect(createdFeedTitles).toEqual(["Database pool exhausted"]);
    });

    test("manually created episode matches directly without taking EpisodeMembershipLock in both onCreateSuccess and take-over", async () => {
      const episodeId: ObjectID = ObjectID.generate();
      const lockSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        EpisodeMembershipLock,
        "run",
      );

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Manual critical episode",
        description: "Created by an operator",
        severityId: CRITICAL_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: undefined,
        currentStateId: STATE_ID,
        episodeNumber: 10,
        createdAt: FEED_STARTS_AT,
      };

      const manualEpisode: Episode = kind.toModel(storedEpisode);

      await invokeOnCreateSuccess(manualEpisode);
      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      expect(lockSpy).not.toHaveBeenCalled();
      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );

      // Follow-up job for manual episode also never acquires EpisodeMembershipLock.
      expect(await runFollowUpJob()).toBe(1);
      expect(lockSpy).not.toHaveBeenCalled();
    });

    test("episode taken out by its grouping rule (#13596) runs no rules, pages nobody, opens no channels and releases held messages", async () => {
      const episodeId: ObjectID = ObjectID.generate();
      queueEnabled = false;

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Empty episode",
        description: "No alert joined",
        severityId: CRITICAL_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 11,
        createdAt: FEED_STARTS_AT,
      };

      const createdInMemory: Episode = kind.toModel(storedEpisode);

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await invokeOnCreateSuccess(createdInMemory);
          // Grouping rule takes the episode out before releasing the lock.
          storedEpisode = null;
        },
      });

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      expect(firstStateChanges).toBe(0);
      expect(addedOwnerTeamIds).toEqual([]);
      expect(pagedPolicyIds).toEqual([]);
      expect(channelsOpenedWithPrivate).toEqual([]);
      expect(createdFeedTitles).toEqual([]);
      expect(heldReleasedCount).toBe(1);
    });

    test("REGRESSION: read failure under EpisodeMembershipLock leaves rule and paging steps to follow-up job (PagingLeftToJob), which runs them on Critical once DB recovers - and a paging retry does not re-run on-call rules", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Waiting episode",
        description: "Raised to Critical",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 12,
        createdAt: FEED_STARTS_AT,
      };

      const staleInMemory: Episode = kind.toModel(storedEpisode);

      // Fail the create chain's rule-input read under EpisodeMembershipLock.
      failEpisodeReadCount = 1;

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await invokeOnCreateSuccess(staleInMemory);
          storedEpisode!.severityId = CRITICAL_SEVERITY_ID;
        },
      });

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      // Nothing matched the stale Minor record!
      expect(storedEpisode!.isPrivate).toBe(false);
      expect(addedOwnerTeamIds).toEqual([]);
      expect(storedEpisode!.labels).toEqual([]);
      expect(pagedPolicyIds).toEqual([]);

      // All four rule/paging steps were left to the follow-up job (and NOT marked done).
      expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.Rest);
      expect(job.data["firstStepsLeft"]).toEqual({
        privacy: {},
        "owner rules": {},
        "label rules": {},
        paging: { onCallRulesToRun: true },
      });
      const progressDone: Array<string> =
        (job.progress as { done?: Array<string> })?.done || [];
      expect(progressDone).not.toContain("privacy");
      expect(progressDone).not.toContain("owner rules");
      expect(progressDone).not.toContain("label rules");
      expect(progressDone).not.toContain("paging");
      expect(heldHandedOverCount).toBe(1);

      // Now fail paging once on job attempt 1 (after on-call rules ran!) to verify retry idempotency (#13626).
      const onCallRuleFindSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        asStubbed(kind.onCallRuleService),
        "findBy",
      );
      failFanOutPolicyReadCount = 1;

      // Job takes 2 attempts: attempt 1 runs Privacy, Owner, Label, OnCallRules, fails in fan-out; attempt 2 retries fan-out ONLY!
      expect(await runFollowUpJob()).toBe(2);

      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );
      // On-call rules were evaluated ONCE (kept in progress across the retry!).
      expect(onCallRuleFindSpy).toHaveBeenCalledTimes(1);
      // Channels opened with settled privacy.
      expect(channelsOpenedWithPrivate).toEqual([true]);
    });

    test("normal paging failure AFTER on-call rules ran (#13595) still leaves PagingLeftToJob without re-running on-call rules", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Waiting episode",
        description: "Raised to Critical",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 13,
        createdAt: FEED_STARTS_AT,
      };

      const staleInMemory: Episode = kind.toModel(storedEpisode);

      // Let rule-input read succeed, then fail the fan-out's onCallDutyPolicies read once on the creating server.
      failFanOutPolicyReadCount = 1;

      const onCallRuleFindSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        asStubbed(kind.onCallRuleService),
        "findBy",
      );

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await invokeOnCreateSuccess(staleInMemory);
          storedEpisode!.severityId = CRITICAL_SEVERITY_ID;
        },
      });

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      // Privacy, Owner, Label, and On-Call rules already ran on the creating server!
      expect(onCallRuleFindSpy).toHaveBeenCalledTimes(1);
      expect(pagedPolicyIds).toEqual([]);

      // Only paging was left, with onCallRulesPaging (NOT onCallRulesToRun).
      const left: JSONObject = job.data["firstStepsLeft"] as JSONObject;
      expect(Object.keys(left)).toEqual(["paging"]);
      expect(
        (left["paging"] as JSONObject)["onCallRulesToRun"],
      ).toBeUndefined();
      expect(
        (
          (left["paging"] as JSONObject)["addedPolicyIds"] as Array<string>
        ).sort(),
      ).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );

      // Follow-up job pages WITHOUT re-running on-call rules!
      expect(await runFollowUpJob()).toBe(1);
      expect(onCallRuleFindSpy).toHaveBeenCalledTimes(1);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );
    });

    test("deadlock safety: onCreateSuccess returns immediately while EpisodeMembershipLock is held, and its createChain waits on the lock without running any rule early", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "Minor opening episode",
        description: "Initial description",
        severityId: MINOR_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 14,
        createdAt: FEED_STARTS_AT,
      };

      const staleInMemory: Episode = kind.toModel(storedEpisode);
      const namespace: string = EpisodeMembershipLock.getNamespace(
        kind.lockKind,
      );

      let onCreateResolvedWhileHeld: boolean = false;
      let waiterSeenWhileHeld: boolean = false;

      await EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          // Must resolve immediately even though we hold EpisodeMembershipLock!
          await invokeOnCreateSuccess(staleInMemory);
          onCreateResolvedWhileHeld = locks.isHeld(
            episodeId.toString(),
            namespace,
          );

          // Let the detached createChain reach EpisodeMembershipLock and block.
          await new Promise<void>((resolve: () => void): void => {
            setTimeout(resolve, 20);
          });

          waiterSeenWhileHeld =
            locks.waitingFor(episodeId.toString(), namespace) === 1;

          // Zero rules ran while the grouping engine still holds the lock!
          expect(storedEpisode!.isPrivate).toBe(false);
          expect(addedOwnerTeamIds).toEqual([]);
          expect(storedEpisode!.labels).toEqual([]);
          expect(pagedPolicyIds).toEqual([]);

          // Raise severity before releasing the lock.
          storedEpisode!.severityId = CRITICAL_SEVERITY_ID;
        },
      });

      expect(onCreateResolvedWhileHeld).toBe(true);
      expect(waiterSeenWhileHeld).toBe(true);

      expect(await CreateChainsInFlight.waitForAll(5000)).toBe(true);

      expect(storedEpisode!.isPrivate).toBe(true);
      expect(addedOwnerTeamIds).toEqual([DBA_TEAM_ID.toString()]);
      expect(storedEpisode!.labels).toEqual([CRITICAL_LABEL_ID.toString()]);
      expect(pagedPolicyIds.sort()).toEqual(
        [
          DBA_POLICY_ID.toString(),
          LABEL_ESCALATION_POLICY_ID.toString(),
        ].sort(),
      );
    });

    test("follow-up job take-over waits on EpisodeMembershipLock and runs nothing when the grouping rule takes the episode out (#13596)", async () => {
      const episodeId: ObjectID = ObjectID.generate();

      storedEpisode = {
        id: episodeId,
        projectId: PROJECT_ID,
        title: "About to be taken out",
        description: "No record joined",
        severityId: CRITICAL_SEVERITY_ID,
        labels: [],
        isPrivate: false,
        onCallDutyPolicyIds: [],
        groupingRuleId: GROUPING_RULE_ID,
        currentStateId: STATE_ID,
        episodeNumber: 15,
        createdAt: FEED_STARTS_AT,
      };

      let releaseRule: () => void = (): void => {};
      const ruleHeld: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseRule = resolve;
        },
      );

      const ruleRun: Promise<void> = EpisodeMembershipLock.run({
        kind: kind.lockKind,
        episodeId: episodeId,
        work: async (): Promise<void> => {
          await ruleHeld;
          storedEpisode = null;
        },
      });

      job.name = "RecordCreatedFollowUp";
      job.data = {
        recordType: kind === ALERT_KIND ? "AlertEpisode" : "IncidentEpisode",
        recordId: episodeId.toString(),
        projectId: PROJECT_ID.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
        context: {
          startingStage: StartingStage.Open,
          feedStartsAt: FEED_STARTS_AT.toISOString(),
          memberIds: [],
          ownerUserIds: [],
          ownerTeamIds: [],
        },
      };

      const takeOverPromise: Promise<number> = runFollowUpJob();

      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 20);
      });

      releaseRule();
      await ruleRun;
      expect(await takeOverPromise).toBe(1);

      expect(firstStateChanges).toBe(0);
      expect(addedOwnerTeamIds).toEqual([]);
      expect(pagedPolicyIds).toEqual([]);
      expect(channelsOpenedWithPrivate).toEqual([]);
      expect(createdFeedTitles).toEqual([]);
    });
  },
);
