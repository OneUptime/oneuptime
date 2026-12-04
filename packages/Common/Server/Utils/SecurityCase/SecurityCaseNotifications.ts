import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import { SecurityCaseFeedEventType } from "../../../Models/DatabaseModels/SecurityCaseFeed";
import SecurityCaseTask from "../../../Models/DatabaseModels/SecurityCaseTask";
import URL from "../../../Types/API/URL";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import Project from "../../../Models/DatabaseModels/Project";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import Queue, { QueueName } from "../../Infrastructure/Queue";
import AccessTokenService from "../../Services/AccessTokenService";
import ProjectService from "../../Services/ProjectService";
import SecurityCaseFeedService from "../../Services/SecurityCaseFeedService";
import SecurityCaseService from "../../Services/SecurityCaseService";
import SecurityCaseTaskService from "../../Services/SecurityCaseTaskService";
import SecurityPlaybookRunService from "../../Services/SecurityPlaybookRunService";
import TeamMemberService from "../../Services/TeamMemberService";
import TeamService from "../../Services/TeamService";
import UserNotificationSettingService from "../../Services/UserNotificationSettingService";
import SharedReads from "../SharedReads";
import UserService from "../../Services/UserService";
import WorkspaceNotificationRuleService from "../../Services/WorkspaceNotificationRuleService";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import QueryHelper from "../../Types/Database/QueryHelper";
import Markdown, { MarkdownContentType } from "../../Types/Markdown";
import logger from "../Logger";
import CallerPermission from "../Permission/CallerPermission";
import PushNotificationUtil from "../PushNotificationUtil";
import CaptureSpan from "../Telemetry/CaptureSpan";
import FeedPersonName, { FEED_NOBODY_NAMED } from "../Feed/FeedPersonName";
import { securityCaseGroupingKey } from "./SecurityCaseIngest";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { Gray500, Red500, Yellow500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import { hasWhatsAppTemplate } from "../../../Types/WhatsApp/WhatsAppEventTemplates";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SMSMessage } from "../../../Types/SMS/SMS";
import Timezone from "../../../Types/Timezone";
import {
  SecurityCaseNotificationChoiceKind,
  SecurityCaseNotificationPriorityChoice,
  describeSecurityCaseNotificationChoice,
  getSecurityCaseNotificationPriorityChoices,
  readSecurityCaseNotificationMinimum,
  reachesNotificationPriorityNow,
} from "../../../Utils/SecurityCase/SecurityCaseNotificationPriority";
import SecurityCasePriorities from "../../../Utils/SecurityCase/SecurityCasePriorities";
import SecurityCaseStatuses from "../../../Utils/SecurityCase/SecurityCaseStatuses";
import {
  SecurityCaseTarget,
  SecurityCaseTargetAlertKind,
  SecurityCaseTargetReading,
  SecurityCaseTargetState,
  describeTargetDuration,
  getTargetVerb,
  readSecurityCaseTarget,
} from "../../../Utils/SecurityCase/SecurityCaseTargets";
import SecurityCasePriority from "../../../Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityCaseValues, {
  ProjectSecurityCaseValues,
} from "./SecurityCaseValues";
import {
  SecurityEntity,
  mergeSecurityEntities,
} from "../../../Types/SecurityCase/SecurityEntity";
import { describeMitreId } from "../../../Types/SecurityEvent/MitreAttack";
import { SETUP_TEST_SOURCE_IP } from "../../../Types/SecurityEvent/SecuritySetupTest";
import { getSecurityPlaybookAction } from "../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import SecurityPlaybookRunStatus from "../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import SecurityPlaybookTrigger from "../../../Types/SecurityPlaybook/SecurityPlaybookTrigger";
import {
  SecurityPlaybookStep,
  parseSecurityPlaybookSteps,
} from "../../../Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  SecurityPlaybookTarget,
  SecurityPlaybookTargetState,
  readStepResults,
} from "../../../Types/SecurityPlaybook/SecurityPlaybookStepResult";
import EmailColorUtil from "../../../Utils/Email/EmailColorUtil";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import { securityCaseSummaryMarkdown } from "../../../Utils/SecurityCase/SecurityCaseMarkdown";
import { buildNotificationSms } from "../../../Utils/Sms/NotificationSms";
import SecurityCaseStepCheck from "../../../Models/DatabaseModels/SecurityCaseStepCheck";
import SecurityCaseStepCheckService from "../../Services/SecurityCaseStepCheckService";
import {
  SecurityCaseStepCheckEvidence,
  readStepCheckEvidence,
} from "../../../Types/SecurityCase/SecurityCaseStepCheckEvidence";
import SecurityCaseStepCheckState from "../../../Types/SecurityCase/SecurityCaseStepCheckState";
import { createTranslator } from "../../../Types/Translator";
import { wordStepCheckSentence } from "../../../Utils/SecurityCase/ResponsePlan/StepCheckSentences";
import {
  WrittenMoment,
  writeMomentInTimezone,
} from "../../../Utils/MomentPhrases";
import {
  SecurityPlaybookApprovalAsk as SecurityPlaybookApprovalAskWords,
  SecurityPlaybookApprovalText,
  getSecurityPlaybookApprovalText,
} from "../../../Utils/SecurityPlaybook/SecurityPlaybookApprovalWords";
import { DEFAULT_READER_LANGUAGE } from "../../../Types/ReaderLanguage";
import { WorkspaceMessageBlock } from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { WorkspaceSentDirectMessage } from "../../Services/WorkspaceUserNotificationService";
import UserLanguage from "../Notification/UserLanguage";
import SecurityPlaybookApprovalReader, {
  SecurityPlaybookApprovalRead,
} from "../SecurityPlaybook/SecurityPlaybookApprovalReader";
import WorkspaceSecurityPlaybookApproval, {
  SecurityPlaybookApprovalMessage,
} from "../Workspace/WorkspaceSecurityPlaybookApproval";
import WorkspaceSecurityPlaybookApprovalMessages from "../Workspace/WorkspaceSecurityPlaybookApprovalMessages";
import ProductBrandingText from "../ProductBrandingText";
import {
  SecurityCaseHandOffReason,
  isSecurityCaseHandOffReason,
} from "../../../Types/SecurityCase/SecurityCaseAi";
import { SECURITY_CASE_HAND_OFF_SENTENCES } from "../../../Types/SecurityCase/SecurityCaseAiWords";
import {
  SecurityCaseAiHoldOutcome,
  isSecurityCaseAiHoldAlerting,
  isSecurityCaseAiHoldHandedOff,
} from "../../../Types/SecurityCase/SecurityCaseAiHold";
import { readSecurityCaseAiActionEvidence } from "../../../Types/SecurityCase/SecurityCaseAiActionEvidence";
import SecurityCaseAiAction from "../../../Models/DatabaseModels/SecurityCaseAiAction";
import SecurityBlock from "../../../Models/DatabaseModels/SecurityBlock";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  RESPONSE_STEP_KINDS,
  isResponseStepOfKind,
} from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanKeys";
import SecurityBlockService from "../../Services/SecurityBlockService";
import SecurityCaseAiActionService from "../../Services/SecurityCaseAiActionService";
import SecurityBlockDestination from "../SecurityBlocklist/SecurityBlockDestination";
import SecurityBlockDestinations from "../SecurityBlocklist/SecurityBlockDestinations";
import {
  SecurityCaseAiHoldAction,
  SecurityCaseAiHoldBlock,
  buildAiHoldAlertMarkdown,
  buildAiHoldResolvedLines,
  buildAiHoldResolvedMarkdown,
  describeAiHoldAsked,
  describeAiHoldDone,
  describeAiHoldDoneLine,
  describeAiHoldEnd,
  getHeldMinutes,
} from "./SecurityCaseAiHoldWords";

/*
 * TELLING PEOPLE ABOUT SECURITY CASES.
 *
 * Three things about a case need a person, and each is sent through the
 * notification settings every other event uses - email, SMS, call, push,
 * WhatsApp, Telegram, Slack, Microsoft Teams and Mattermost messages to the
 * person, webhooks - as the person chose (User Settings > Notification
 * Settings):
 *
 *  - A case opens, or rises, at the priority the person chose (High and
 *    above when they chose none): SEND_SECURITY_CASE_OPENED_NOTIFICATION, to
 *    everyone who can read the case. Once per person: the case keeps the
 *    highest priority people were told about it at
 *    (notifiedSecurityCasePriorityId), so a
 *    rise is told only to the people whose priority it newly reaches.
 *  - A case is assigned to the person, or to a team they are on:
 *    SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION.
 *  - A playbook step on a case waits for approval:
 *    SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION, to the people on the case
 *    who can approve it - its assignee and its team's members - or, when
 *    none of them can, to everyone who can.
 *  - A case is about to miss a response target its priority sets, or misses
 *    it (SecurityCaseTargetCheck): SEND_SECURITY_CASE_TARGET_NOTIFICATION,
 *    to the people on the case - its assignee and its team's members - or,
 *    when nobody is, to the people told about cases at its priority. Never
 *    held back: it is about a deadline.
 *  - A task on a case is handed to a person (SecurityCaseTaskService):
 *    SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION, to that person.
 *  - A step of the case's Response Plan that OneUptime saw done stops
 *    holding - the address got through again, the account is active again
 *    (SecurityCaseStepCheckRunner, #10340):
 *    SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION, to the people on the
 *    case or, when nobody is, to the people told about cases at its
 *    priority. Never held back: the attacker is back.
 *
 * Each is also posted to the Slack and Microsoft Teams channels and chats the
 * project's Security Case rules name (WorkspaceNotificationRuleService), and
 * the case's feed says who was told. A rule's Updates step picks which of the
 * four notices it posts - priority reached, assigned, approval requested,
 * response targets (issue #7936) - so each is posted with its kind
 * (postToChannels); a rule saved before the step posts all four, as it did.
 * A task handed to somebody is told to that person only.
 *
 * Only people who can read the case are ever told about it: a case is the
 * investigation trail of a possible breach, which a project-wide Viewer is
 * not shown, and a notification is the case in another place. Whether a
 * person can read it is asked of the same check a read of theirs goes
 * through, labels and blocks included. Nobody is told about what they did
 * themselves, and nobody is told about the setup test's case: the test
 * notifies, pages and contains nothing.
 *
 * The case's service, the detection ingest and the playbook engine only
 * queue a job (SECURITY_CASE_NOTIFICATION_JOB) and never wait on, or fail
 * on, a notification; the Worker sends it.
 */
export const SECURITY_CASE_NOTIFICATION_JOB: string =
  "SecurityCases:SendNotification";

/*
 * How long a new or raised case waits before people are told: long enough
 * for what opened it to finish around it - the detection ingest attaches the
 * case's first detection and may raise it with the next one of its batch, the
 * Case Opened playbooks start and may assign it - so one message describes
 * the case as it stands.
 */
export const SECURITY_CASE_PRIORITY_NOTIFICATION_DELAY_MS: number = 15 * 1000;

/*
 * A case first told about this long after it opened has been open a while:
 * its message says it rose to its priority, not that it is new.
 */
const NEW_CASE_WINDOW_MS: number = 60 * 60 * 1000;

// At most this many entities are named in a message; the rest are counted.
const ENTITY_NAME_LIMIT: number = 10;

// What a held case's summary or notice reads of what was done on it (#10353).
const AI_HOLD_ACTIONS_READ_LIMIT: number = 200;
const AI_HOLD_BLOCKS_READ_LIMIT: number = 20;
const AI_HOLD_CHECKS_READ_LIMIT: number = 100;

export interface SecurityCaseAiHoldWork {
  // OneUptime AI's log of the case, oldest first.
  actions: Array<SecurityCaseAiHoldAction>;
  // The blocks the case made, and where the project's blocklist is enforced.
  blocks: Array<SecurityCaseAiHoldBlock>;
  destinations: Array<string>;
  // OneUptime saw every request from the case's addresses turned away.
  isNothingThrough: boolean;
}

export enum SecurityCaseNotificationKind {
  PriorityReached = "PriorityReached",
  Assigned = "Assigned",
  ApprovalRequested = "ApprovalRequested",
  TargetAlert = "TargetAlert",
  TaskAssigned = "TaskAssigned",
  StepRegressed = "StepRegressed",
  // OneUptime AI handed the case to people (#10352).
  AiHandedOff = "AiHandedOff",
}

export interface SecurityCaseRecipient {
  userId: ObjectID;
  /*
   * Their account as OneUptime read it - its name and address - under their
   * id: what a line names them by, through FeedPersonName (#10681). Never
   * placed in a line or message itself: it holds their address, and a
   * case's feed, its channels and its emails to the people on it are read
   * by others.
   */
  account: User;
  // Their own time zone, for a due time written in an email.
  timezone?: Timezone | undefined;
  /*
   * The clock they chose (User.clockFormat), beside their time zone: every
   * time a message writes them is on it (#11595). None for Automatic.
   */
  clockFormat?: string | undefined;
}

// What every message about a case says about it.
export interface SecurityCaseMessageFacts {
  caseId: ObjectID;
  projectId: ObjectID;
  number: string;
  title: string;
  // The case's priority and status, as the project names them.
  priority: string;
  priorityColor: Color;
  /*
   * At or above the project's critical priority: sent at once, never held
   * for a rollup, and asked to be acknowledged on a phone.
   */
  isCritical: boolean;
  status: string;
  source: string;
  assignee: string;
  entities: Array<SecurityEntity>;
  mitreTactics: Array<string>;
  detectionCount: number;
  projectName: string;
  url: string;
  descriptionHtml: string;
}

// What one notification says, in every form a person may receive it.
export interface SecurityCaseMessage {
  eventType: NotificationSettingEventType;
  subject: string;
  templateType: EmailTemplateType;
  emailVars: Dictionary<string>;
  smsText: string;
  callText: string;
  pushTitle: string;
  pushBody: string;
  pushType: string;
  requireInteraction: boolean;
  forceImmediate: boolean;
}

/*
 * A notice's own Slack and Microsoft Teams message to one person
 * (UserNotificationSettingService.sendUserNotification's workspaceMessage):
 * an approval, with its buttons, as each chat draws it.
 */
export interface SecurityCaseWorkspaceMessage {
  messageBlocks: Array<WorkspaceMessageBlock>;
  messageBlocksByWorkspaceType?:
    | Partial<Record<WorkspaceType, Array<WorkspaceMessageBlock>>>
    | undefined;
  notificationText: string;
  onSent?: ((sent: WorkspaceSentDirectMessage) => Promise<void>) | undefined;
}

// A job's own words, read back from the queue.
function readId(data: JSONObject, key: string): ObjectID | undefined {
  const value: JSONValue | undefined = data[key];

  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? new ObjectID(value)
    : undefined;
}

function readText(data: JSONObject, key: string): string | undefined {
  const value: JSONValue | undefined = data[key];

  return typeof value === "string" && value ? value : undefined;
}

// "a1, a2 and 3 more": what a message names a case's entities by.
export function describeEntities(entities: Array<SecurityEntity>): string {
  const shown: Array<string> = entities
    .slice(0, ENTITY_NAME_LIMIT)
    .map((entity: SecurityEntity): string => {
      return `${entity.value} (${entity.type})`;
    });
  const more: number = entities.length - shown.length;

  return `${shown.join(", ")}${more > 0 ? `, and ${more} more` : ""}`;
}

// "Critical only", "High and above": a person's choice, as the setting names it.
export function describePriorityChoice(
  choice: Pick<SecurityCaseNotificationPriorityChoice, "name" | "kind">,
): string {
  return describeSecurityCaseNotificationChoice(choice);
}

/*
 * A person's chosen minimum as a choice of the setting: its name, and
 * whether it is the top priority, the last one or one between - read off
 * the whole list, archived priorities among them.
 */
export function getChosenPriorityChoice(data: {
  priorities: ReadonlyArray<SecurityCasePriority>;
  minimum: SecurityCasePriority;
}): Pick<SecurityCaseNotificationPriorityChoice, "name" | "kind"> {
  const choice: SecurityCaseNotificationPriorityChoice | undefined =
    getSecurityCaseNotificationPriorityChoices({
      priorities: data.priorities,
      currentId: data.minimum.id,
    }).find((candidate: SecurityCaseNotificationPriorityChoice): boolean => {
      return candidate.priorityId === data.minimum.id?.toString();
    });

  return (
    choice || {
      name: data.minimum.name || "",
      kind: SecurityCaseNotificationChoiceKind.AndAbove,
    }
  );
}

// "Step 2 (Contain CrowdStrike host)".
export function describeStep(
  stepNumber: number,
  step: SecurityPlaybookStep | undefined,
): string {
  const title: string = step
    ? getSecurityPlaybookAction(step.action)?.title || step.action
    : "";

  return title ? `step ${stepNumber} (${title})` : `step ${stepNumber}`;
}

// How a run started, for the approval email's "Started" row.
export function describeRunTrigger(
  trigger: SecurityPlaybookTrigger | string | undefined,
): string {
  switch (trigger) {
    case SecurityPlaybookTrigger.CaseOpened:
      return "Automatically, when the case opened";
    case SecurityPlaybookTrigger.DetectionAdded:
      return "Automatically, for a new detection";
    case SecurityPlaybookTrigger.TriagedAsLikelyMalicious:
      return "Automatically, when AI triage read the case as Likely Malicious";
    case SecurityPlaybookTrigger.OneUptimeAi:
      return "By OneUptime AI, which is working the case";
    case SecurityPlaybookTrigger.AutomaticResponse:
      return "Automatically, by an automatic response policy";
    default:
      return "By hand";
  }
}

// The setup test's case is about its documentation address, and nobody is told about it.
export function isSetupTestCase(
  securityCase: Pick<SecurityCase, "groupingKey">,
): boolean {
  return (
    securityCase.groupingKey ===
    securityCaseGroupingKey({
      groupValue: SETUP_TEST_SOURCE_IP,
      fingerprint: "",
    })
  );
}

/*
 * What people are told when a case opens at their priority, or rises to it:
 * new when nobody was told about it before and it opened within the hour,
 * risen otherwise. A case OneUptime AI responded first to (#10353) says why
 * people are told now and what OneUptime AI already did (aiHold), and is
 * never held back in a rollup: it waited already.
 */
export function buildPriorityReachedMessage(data: {
  facts: SecurityCaseMessageFacts;
  isNew: boolean;
  minimum: Pick<SecurityCaseNotificationPriorityChoice, "name" | "kind">;
  aiHold?:
    | {
        // Why people are told now (SecurityCaseAiHoldWords.describeAiHoldEnd).
        reason: string;
        // What OneUptime AI already did, a line each.
        done: Array<string>;
      }
    | undefined;
}): SecurityCaseMessage {
  const { facts, isNew } = data;
  const headline: string = isNew
    ? `New ${facts.priority} security case ${facts.number}`
    : `Security case ${facts.number} is now ${facts.priority}`;
  const doneLine: string = data.aiHold
    ? describeAiHoldDoneLine(data.aiHold.done)
    : "";

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
    subject: isNew
      ? `[${facts.number}] New ${facts.priority} security case: ${facts.title}`
      : `[${facts.number}] Security case is now ${facts.priority}: ${facts.title}`,
    templateType: EmailTemplateType.SecurityCaseOpened,
    emailVars: {
      ...getCaseEmailVars(facts),
      emailTitle: `Security Case ${facts.number}: ${facts.title}`,
      leadSentence: data.aiHold
        ? `A new ${facts.priority} security case opened in ${facts.projectName}. ${data.aiHold.reason}`
        : isNew
          ? `A new ${facts.priority} security case opened in ${facts.projectName}. Nobody may be on it yet.`
          : `This security case in ${facts.projectName} is now ${facts.priority}.`,
      reasonSentence: `You can see this project's security cases, and you are told about cases at your chosen priority: ${describePriorityChoice(data.minimum)}. Change it in User Settings > Notification Settings.`,
      ...(data.aiHold ? { aiHoldReason: data.aiHold.reason } : {}),
      ...(doneLine ? { aiHoldDone: doneLine } : {}),
    },
    smsText: buildNotificationSms(
      data.aiHold
        ? `New ${facts.priority} security case ${facts.number}: ${facts.title}. ${data.aiHold.reason}`
        : isNew
          ? `New ${facts.priority} security case ${facts.number}: ${facts.title}.`
          : `Security case ${facts.number} is now ${facts.priority}: ${facts.title}.`,
    ),
    callText: data.aiHold
      ? `This is a message from OneUptime. ${headline}: ${facts.title}. ${data.aiHold.reason} Open OneUptime to look into it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`
      : `This is a message from OneUptime. ${headline}: ${facts.title}. Open OneUptime to look into it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: headline,
    pushBody: data.aiHold
      ? `${facts.title}: ${data.aiHold.reason}`
      : `${facts.title} (${facts.projectName})`,
    pushType: "security-case-opened",
    requireInteraction: facts.isCritical,
    // A Critical case is never held back in an email rollup, nor one that waited for OneUptime AI.
    forceImmediate: facts.isCritical || Boolean(data.aiHold),
  };
}

/*
 * What a person is told when a case is assigned to them, or to a team they
 * are on. `assignedBy` names who did it: a person, or a playbook.
 */
export function buildAssignedMessage(data: {
  facts: SecurityCaseMessageFacts;
  teamName?: string | undefined;
  assignedBy?: string | undefined;
}): SecurityCaseMessage {
  const { facts } = data;
  const toWhom: string = data.teamName ? data.teamName : "you";
  const assignedTo: string = data.teamName
    ? `${data.teamName}, a team you are on`
    : "you";

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
    subject: `[${facts.number}] Security case assigned to ${toWhom}: ${facts.title}`,
    templateType: EmailTemplateType.SecurityCaseAssigned,
    emailVars: {
      ...getCaseEmailVars(facts),
      emailTitle: `Security Case ${facts.number}: ${facts.title}`,
      leadSentence: data.assignedBy
        ? `${data.assignedBy} assigned this ${facts.priority} security case to ${assignedTo}.`
        : `This ${facts.priority} security case was assigned to ${assignedTo}.`,
      reasonSentence: data.teamName
        ? `You are on ${data.teamName}, the team this case is assigned to. Change these emails in User Settings > Notification Settings.`
        : "This case was assigned to you. Change these emails in User Settings > Notification Settings.",
    },
    smsText: buildNotificationSms(
      `Security case ${facts.number} (${facts.priority}) is assigned to ${toWhom}: ${facts.title}.`,
    ),
    callText: `This is a message from OneUptime. Security case ${facts.number}, priority ${facts.priority}, is assigned to ${toWhom}: ${facts.title}. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `Security case ${facts.number} assigned to ${toWhom}`,
    pushBody: `${facts.priority}: ${facts.title}`,
    pushType: "security-case-assigned",
    requireInteraction: facts.isCritical,
    forceImmediate: facts.isCritical,
  };
}

/*
 * What the approval email says of the step, so nobody approves blind: what
 * it does, to what and why each target is one, what it leaves alone, the
 * evidence, and whether it can be undone - in English, as the email is
 * written (SecurityPlaybookApprovalWords).
 */
export interface SecurityPlaybookApprovalEmailEvidence {
  action: string;
  // The proposed targets, each with why it is one.
  targets: Array<string>;
  // The protected ones, which the step never acts on.
  leftAlone: Array<string>;
  evidence: Array<string>;
  undo: string;
}

// An approval's evidence, as its email says it.
export function getApprovalEmailEvidence(
  ask: SecurityPlaybookApprovalAskWords,
): SecurityPlaybookApprovalEmailEvidence {
  const text: SecurityPlaybookApprovalText = getSecurityPlaybookApprovalText({
    ask,
    context: WorkspaceSecurityPlaybookApproval.getContext(
      DEFAULT_READER_LANGUAGE,
    ),
  });

  return {
    action: text.action,
    targets: text.targets,
    leftAlone: text.leftAlone,
    evidence: text.evidence,
    undo: text.undo,
  };
}

/*
 * What a person is told when a playbook step on a case waits for approval:
 * the run does nothing until somebody approves or rejects it, so it is never
 * held back in an email rollup. The email's button opens the approval on the
 * case, never approves it: a mail scanner follows links.
 */
export function buildApprovalRequestedMessage(data: {
  facts: SecurityCaseMessageFacts;
  playbookName: string;
  stepDescription: string;
  startedBy: string;
  isOnCase: boolean;
  // What a Contain step proposes to act on, for the approver to check.
  targets?: Array<string> | undefined;
  // What the step does, to what, why, and what can be undone.
  evidence?: SecurityPlaybookApprovalEmailEvidence | undefined;
  // The approval on the case: where the email's button and the push open.
  approvalUrl?: string | undefined;
}): SecurityCaseMessage {
  const { facts } = data;
  const targets: string = (data.targets || []).join(", ");
  const evidence: SecurityPlaybookApprovalEmailEvidence | undefined =
    data.evidence;

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
    subject: `[${facts.number}] Approval needed: ${data.playbookName}, ${data.stepDescription}`,
    templateType: EmailTemplateType.SecurityPlaybookApprovalRequested,
    emailVars: {
      ...getCaseEmailVars(facts),
      emailTitle: `Approval needed: ${data.playbookName}`,
      leadSentence: `Playbook ${data.playbookName} is waiting for someone to approve ${data.stepDescription} on security case ${facts.number}. The run does nothing until somebody approves or rejects it on the case.`,
      reasonSentence: data.isOnCase
        ? "You can approve playbook steps, and this case is assigned to you or to a team you are on. Change these emails in User Settings > Notification Settings."
        : "You can approve playbook steps, and nobody the case is assigned to can. Change these emails in User Settings > Notification Settings.",
      playbookName: data.playbookName,
      stepDescription: data.stepDescription,
      stepTargets:
        evidence && evidence.targets.length > 0
          ? evidence.targets.join("; ")
          : targets,
      startedBy: data.startedBy,
      approvalAction: evidence?.action || "",
      approvalLeftAlone: (evidence?.leftAlone || []).join("; "),
      approvalEvidence: (evidence?.evidence || []).join(" "),
      approvalUndo: evidence?.undo || "",
      caseViewLink: data.approvalUrl || facts.url,
    },
    smsText: buildNotificationSms(
      `Approval needed on security case ${facts.number}: playbook ${data.playbookName}, ${data.stepDescription}${targets ? ` on ${targets}` : ""}.`,
    ),
    callText: `This is a message from OneUptime. Playbook ${data.playbookName} is waiting for your approval on security case ${facts.number}: ${facts.title}. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `Approval needed: ${data.playbookName}`,
    pushBody: `${data.stepDescription} on ${facts.number}: ${facts.title}`,
    pushType: "security-playbook-approval",
    requireInteraction: true,
    forceImmediate: true,
  };
}

// "Acknowledge", "Contain": a target as a row of an email names it.
function capitalize(word: string): string {
  return word ? `${word.charAt(0).toUpperCase()}${word.substring(1)}` : word;
}

// Why a person hears about a target: on the case, or watching its priority.
export interface SecurityCaseTargetAudience {
  // On the case: its assignee, or a member of its team (`teamName`).
  isOnCase: boolean;
  teamName?: string | undefined;
  // Told as one who chose to hear about cases at this priority.
  minimum?: Pick<SecurityCaseNotificationPriorityChoice, "name" | "kind">;
}

/*
 * What a person is told when a case is about to miss a response target, or
 * misses it (SecurityCaseTargetCheck): which target, how long it was, when
 * it is due - in their own time zone, on their own clock (#11595) - and
 * why they are the one told.
 */
export function buildTargetAlertMessage(data: {
  facts: SecurityCaseMessageFacts;
  target: SecurityCaseTarget;
  alertKind: SecurityCaseTargetAlertKind;
  dueAt: Date;
  // The priority's target, in minutes; null when it has none any more.
  targetInMinutes: number | null;
  now: Date;
  audience: SecurityCaseTargetAudience;
  timezone?: Timezone | undefined;
  // The clock the person chose (User.clockFormat): 12-hour on Automatic.
  clockFormat?: string | undefined;
}): SecurityCaseMessage {
  const { facts } = data;
  const verb: string = getTargetVerb(data.target);
  const isMissed: boolean =
    data.alertKind === SecurityCaseTargetAlertKind.Missed;
  const targetDuration: string | undefined =
    data.targetInMinutes !== null
      ? describeTargetDuration(data.targetInMinutes)
      : undefined;
  // At least a minute: "0 minutes left" says nothing to act on.
  const timeLeft: string = describeTargetDuration(
    Math.max(1, Math.ceil((data.dueAt.getTime() - data.now.getTime()) / 60000)),
  );

  const what: string = isMissed
    ? `missed its ${verb} target`
    : `is about to miss its ${verb} target`;

  let leadSentence: string;

  /*
   * What happened, then what is left: "is due in", as the case's header and
   * Overview say it.
   */
  if (data.target === SecurityCaseTarget.Acknowledge) {
    leadSentence = isMissed
      ? `Nobody has taken this ${facts.priority} security case on, and it missed its acknowledge target${targetDuration ? ` of ${targetDuration}` : ""}.`
      : `Nobody has taken this ${facts.priority} security case on yet, and its acknowledge target is due in ${timeLeft}.`;
  } else {
    leadSentence = isMissed
      ? `This ${facts.priority} security case is not contained yet, and it missed its contain target${targetDuration ? ` of ${targetDuration}` : ""}.`
      : `This ${facts.priority} security case is not contained yet, and its contain target is due in ${timeLeft}.`;
  }

  const settingsSentence: string =
    "Change these emails in User Settings > Notification Settings.";
  let reasonSentence: string;

  if (data.audience.isOnCase) {
    reasonSentence = data.audience.teamName
      ? `You are on ${data.audience.teamName}, the team this case is assigned to. ${settingsSentence}`
      : `This case is assigned to you. ${settingsSentence}`;
  } else {
    reasonSentence = data.audience.minimum
      ? `Nobody is on this case yet, and you are told about cases at your chosen priority: ${describePriorityChoice(data.audience.minimum)}. ${settingsSentence}`
      : `Nobody is on this case yet, and you are told about cases at its priority. ${settingsSentence}`;
  }

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
    subject: isMissed
      ? `[${facts.number}] Missed its ${verb} target: ${facts.title}`
      : `[${facts.number}] About to miss its ${verb} target: ${facts.title}`,
    templateType: EmailTemplateType.SecurityCaseTargetDue,
    emailVars: {
      ...getCaseEmailVars(facts),
      /*
       * The heading says what happened, as the push does: the case's title
       * is the first row under it. "Security Case CASE-12: <title>" said
       * nothing a reader could not have read in any other case email.
       */
      emailTitle: `${facts.number} ${what}`,
      leadSentence,
      reasonSentence,
      targetText: targetDuration
        ? `${capitalize(verb)} within ${targetDuration}`
        : capitalize(verb),
      dueTime: OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: data.dueAt,
        timezones: data.timezone ? [data.timezone] : [],
        use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(data),
      }),
    },
    smsText: buildNotificationSms(
      isMissed
        ? `Security case ${facts.number} (${facts.priority}) missed its ${verb} target: ${facts.title}.`
        : `Security case ${facts.number} (${facts.priority}) is about to miss its ${verb} target, ${timeLeft} left: ${facts.title}.`,
    ),
    callText: isMissed
      ? `This is a message from OneUptime. Security case ${facts.number}, priority ${facts.priority}, missed its ${verb} target: ${facts.title}. Open OneUptime to work it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`
      : `This is a message from OneUptime. Security case ${facts.number}, priority ${facts.priority}, is about to miss its ${verb} target, with ${timeLeft} left: ${facts.title}. Open OneUptime to work it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `${facts.number} ${what}`,
    pushBody: isMissed
      ? `${facts.priority}: ${facts.title}`
      : `${timeLeft} left. ${facts.priority}: ${facts.title}`,
    pushType: "security-case-target",
    // A deadline: seen at once, never held back.
    requireInteraction: true,
    forceImmediate: true,
  };
}

/*
 * What a person is told when a task on a case is handed to them. `assignedBy`
 * names who did it. The email's button opens the case's Tasks page.
 */
export function buildTaskAssignedMessage(data: {
  facts: SecurityCaseMessageFacts;
  taskTitle: string;
  assignedBy?: string | undefined;
  tasksUrl: string;
}): SecurityCaseMessage {
  const { facts } = data;

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
    subject: `[${facts.number}] Task for you: ${data.taskTitle}`,
    templateType: EmailTemplateType.SecurityCaseTaskAssigned,
    emailVars: {
      ...getCaseEmailVars(facts),
      caseViewLink: data.tasksUrl,
      /*
       * As its push says it: short enough that the case's number keeps to
       * one line ("CASE-" and "142" broke apart at a 640px inbox).
       */
      emailTitle: `Task for you on ${facts.number}`,
      leadSentence: data.assignedBy
        ? `${data.assignedBy} assigned you a task on this ${facts.priority} security case.`
        : `You have a task on this ${facts.priority} security case.`,
      reasonSentence:
        "A task on this case was assigned to you. Change these emails in User Settings > Notification Settings.",
      taskTitle: data.taskTitle,
    },
    smsText: buildNotificationSms(
      `Task for you on security case ${facts.number}: ${data.taskTitle}.`,
    ),
    callText: `This is a message from OneUptime. You have a task on security case ${facts.number}, priority ${facts.priority}: ${data.taskTitle}. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `Task for you on ${facts.number}`,
    pushBody: data.taskTitle,
    pushType: "security-case-task-assigned",
    requireInteraction: false,
    forceImmediate: facts.isCritical,
  };
}

/*
 * What a person is told when a step of a case's Response Plan that
 * OneUptime saw done stops holding: what it saw, in a sentence
 * ("35.205.11.131 got through again at 11:05: the block is not holding."),
 * and the step. Both are escaped wherever they are drawn: an address, a
 * user or a host can be an attacker's own input.
 */
export function buildStepRegressedMessage(data: {
  facts: SecurityCaseMessageFacts;
  line: string;
  stepTitle: string;
  isOnCase: boolean;
}): SecurityCaseMessage {
  const { facts } = data;

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
    subject: `[${facts.number}] A step stopped holding: ${data.line}`,
    templateType: EmailTemplateType.SecurityCaseStepRegressed,
    emailVars: {
      ...getCaseEmailVars(facts),
      emailTitle: `A step stopped holding on ${facts.number}`,
      leadSentence: `A step of this ${facts.priority} security case's Response Plan that OneUptime saw done is not holding any more.`,
      reasonSentence: data.isOnCase
        ? "You are on this case. Change these emails in User Settings > Notification Settings."
        : "Nobody is on this case, and you are told about cases at its priority. Change these emails in User Settings > Notification Settings.",
      evidenceLine: data.line,
      stepTitle: data.stepTitle,
    },
    smsText: buildNotificationSms(
      `Security case ${facts.number}: a step stopped holding. ${data.line}`,
    ),
    callText: `This is a message from OneUptime. A step of security case ${facts.number}, priority ${facts.priority}, stopped holding. ${data.line} To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `A step stopped holding on ${facts.number}`,
    pushBody: data.line,
    pushType: "security-case-step-regressed",
    requireInteraction: facts.isCritical,
    forceImmediate: true,
  };
}

/*
 * What the people on a case - or, with nobody on it, those told about cases
 * at its priority - are told when OneUptime AI hands it to them (#10352):
 * that it did, and why, in OneUptime's own words.
 */
export function buildAiHandedOffMessage(data: {
  facts: SecurityCaseMessageFacts;
  reason: string;
  isOnCase: boolean;
}): SecurityCaseMessage {
  const { facts } = data;
  const aiName: string = `${ProductBrandingText.getProductName()} AI`;

  return {
    eventType:
      NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
    subject: `[${facts.number}] ${aiName} handed this case to people`,
    templateType: EmailTemplateType.SecurityCaseAiHandedOff,
    emailVars: {
      ...getCaseEmailVars(facts),
      emailTitle: `${aiName} handed ${facts.number} to people`,
      leadSentence: `${aiName} was working this ${facts.priority} security case, and now a person has to.`,
      reasonSentence: data.isOnCase
        ? "You are on this case. Change these emails in User Settings > Notification Settings."
        : "Nobody is on this case, and you are told about cases at its priority. Change these emails in User Settings > Notification Settings.",
      handOffReason: data.reason,
    },
    smsText: buildNotificationSms(
      `Security case ${facts.number}: ${aiName} handed it to people. ${data.reason}`,
    ),
    callText: `This is a message from OneUptime. ${aiName} handed security case ${facts.number}, priority ${facts.priority}, to people. ${data.reason} To change these calls go to User Settings in the OneUptime Dashboard. Good bye.`,
    pushTitle: `${aiName} handed ${facts.number} to people`,
    pushBody: data.reason,
    pushType: "security-case-ai-handed-off",
    requireInteraction: facts.isCritical,
    forceImmediate: true,
  };
}

// The case's own rows of its emails.
function getCaseEmailVars(facts: SecurityCaseMessageFacts): Dictionary<string> {
  return {
    caseNumber: facts.number,
    caseTitle: facts.title,
    casePriority: facts.priority,
    caseStatus: facts.status,
    caseSource: facts.source,
    caseAssignee: facts.assignee,
    caseEntities: describeEntities(facts.entities),
    caseMitreTactics: facts.mitreTactics
      .map((tactic: string): string => {
        return describeMitreId(tactic);
      })
      .join(", "),
    caseDescription: facts.descriptionHtml,
    caseViewLink: facts.url,
    projectName: facts.projectName,
    priorityBadgeText: facts.priority,
    ...EmailColorUtil.getTemplateVariables("priority", facts.priorityColor),
  };
}

// The case in a few lines, after what happened, for Slack and Microsoft Teams.
export function buildChannelMarkdown(data: {
  headline: MarkdownText;
  facts: SecurityCaseMessageFacts;
}): MarkdownText {
  return FeedMarkdown.join(
    [
      data.headline,
      securityCaseSummaryMarkdown({
        caseNumber: data.facts.number,
        title: data.facts.title,
        priority: data.facts.priority,
        status: data.facts.status,
        assignee:
          data.facts.assignee === "Unassigned"
            ? undefined
            : data.facts.assignee,
        detectionCount: data.facts.detectionCount,
        entities: data.facts.entities,
        mitreTactics: data.facts.mitreTactics,
        url: data.facts.url,
      }),
    ],
    "\n\n",
  );
}

// "3 people", "1 person".
function people(count: number): string {
  return `${count} ${count === 1 ? "person" : "people"}`;
}

export default class SecurityCaseNotifications {
  // ---------- Queueing: what the case's writers call ----------

  /*
   * The case opened, or its priority went up: tell the people whose chosen
   * priority it reaches. `actorUserId` is the person who opened or raised it,
   * who is not told.
   */
  @CaptureSpan()
  public static async caseReachedPriority(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    actorUserId?: ObjectID | undefined;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.PriorityReached,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        ...(data.actorUserId
          ? { actorUserId: data.actorUserId.toString() }
          : {}),
      },
      SECURITY_CASE_PRIORITY_NOTIFICATION_DELAY_MS,
    );
  }

  /*
   * The case was assigned to a user, a team, or both. `actorUserId` made the
   * change, `playbookName` when a playbook did.
   */
  @CaptureSpan()
  public static async caseAssigned(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    userId?: ObjectID | undefined;
    teamId?: ObjectID | undefined;
    actorUserId?: ObjectID | undefined;
    playbookName?: string | undefined;
  }): Promise<void> {
    if (!data.userId && !data.teamId) {
      return;
    }

    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.Assigned,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        ...(data.userId ? { userId: data.userId.toString() } : {}),
        ...(data.teamId ? { teamId: data.teamId.toString() } : {}),
        ...(data.actorUserId
          ? { actorUserId: data.actorUserId.toString() }
          : {}),
        ...(data.playbookName ? { playbookName: data.playbookName } : {}),
      },
      0,
    );
  }

  // A run stopped in Waiting for Approval.
  @CaptureSpan()
  public static async approvalRequested(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    runId: ObjectID;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.ApprovalRequested,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        runId: data.runId.toString(),
      },
      0,
    );
  }

  /*
   * A case is about to miss a response target, or missed it
   * (SecurityCaseTargetCheck, which stamped it so it is said once).
   */
  @CaptureSpan()
  public static async targetAlert(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    target: SecurityCaseTarget;
    alertKind: SecurityCaseTargetAlertKind;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.TargetAlert,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        target: data.target,
        alertKind: data.alertKind,
      },
      0,
    );
  }

  /*
   * A task on a case was handed to a person. `actorUserId` handed it over,
   * and is not told about handing a task to themselves.
   */
  @CaptureSpan()
  public static async taskAssigned(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    taskId: ObjectID;
    userId: ObjectID;
    actorUserId?: ObjectID | undefined;
  }): Promise<void> {
    if (data.actorUserId && data.actorUserId.equals(data.userId)) {
      return;
    }

    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.TaskAssigned,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        taskId: data.taskId.toString(),
        userId: data.userId.toString(),
        ...(data.actorUserId
          ? { actorUserId: data.actorUserId.toString() }
          : {}),
      },
      0,
    );
  }

  /*
   * A step of the case's Response Plan that OneUptime saw done stopped
   * holding (SecurityCaseStepCheckRunner, which wrote it so it is said
   * once).
   */
  @CaptureSpan()
  public static async stepRegressed(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    stepKey: string;
    // The step as the plan says it, in English.
    stepTitle: string;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.StepRegressed,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        stepKey: data.stepKey,
        stepTitle: data.stepTitle,
      },
      0,
    );
  }

  /*
   * OneUptime AI handed the case to people, and why (SecurityCaseHandOff,
   * #10352). Never held back.
   */
  @CaptureSpan()
  public static async aiHandedOff(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    reason: SecurityCaseHandOffReason;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.AiHandedOff,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        reason: data.reason,
      },
      0,
    );
  }

  /*
   * OneUptime AI's hold of a new case's alerts ended (SecurityCaseAiHold,
   * #10353): what it held is sent now, as the hold's end calls for
   * (notifyPriorityReached reads how it ended) - at once, since it waited
   * already. `actorUserId` ended it - pressed Page now, took the case - and
   * is not told.
   */
  @CaptureSpan()
  public static async aiHoldEnded(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    actorUserId?: ObjectID | undefined;
  }): Promise<void> {
    await this.enqueue(
      {
        kind: SecurityCaseNotificationKind.PriorityReached,
        projectId: data.projectId.toString(),
        securityCaseId: data.securityCaseId.toString(),
        ...(data.actorUserId
          ? { actorUserId: data.actorUserId.toString() }
          : {}),
      },
      0,
    );
  }

  // Never throws: a case's change must not fail because nobody could be told.
  private static async enqueue(
    data: JSONObject,
    delayInMs: number,
  ): Promise<void> {
    try {
      await Queue.addJob(
        QueueName.Worker,
        `security-case-notification-${ObjectID.generate().toString()}`,
        SECURITY_CASE_NOTIFICATION_JOB,
        data,
        {
          ...(delayInMs > 0 ? { delayInMs } : {}),
          attempts: 3,
          backoffDelayInMs: 10000,
          skipExistenceCheck: true,
        },
      );
    } catch (error) {
      logger.error(
        `SecurityCaseNotifications: could not queue a ${String(data["kind"])} notification for case ${String(data["securityCaseId"])}:`,
      );
      logger.error(error);
    }
  }

  // ---------- The job ----------

  @CaptureSpan()
  public static async runJob(data: JSONObject): Promise<void> {
    const projectId: ObjectID | undefined = readId(data, "projectId");
    const securityCaseId: ObjectID | undefined = readId(data, "securityCaseId");

    if (!projectId || !securityCaseId) {
      logger.warn(
        "SecurityCaseNotifications: a notification job without its project or case was dropped.",
      );
      return;
    }

    switch (readText(data, "kind")) {
      case SecurityCaseNotificationKind.PriorityReached:
        await this.notifyPriorityReached({
          projectId,
          securityCaseId,
          actorUserId: readId(data, "actorUserId"),
        });
        return;
      case SecurityCaseNotificationKind.Assigned:
        await this.notifyAssigned({
          projectId,
          securityCaseId,
          userId: readId(data, "userId"),
          teamId: readId(data, "teamId"),
          actorUserId: readId(data, "actorUserId"),
          playbookName: readText(data, "playbookName"),
        });
        return;
      case SecurityCaseNotificationKind.ApprovalRequested: {
        const runId: ObjectID | undefined = readId(data, "runId");

        if (runId) {
          await this.notifyApprovalRequested({
            projectId,
            securityCaseId,
            runId,
          });
        }
        return;
      }
      case SecurityCaseNotificationKind.TargetAlert: {
        const target: string | undefined = readText(data, "target");
        const alertKind: string | undefined = readText(data, "alertKind");

        if (
          (target === SecurityCaseTarget.Acknowledge ||
            target === SecurityCaseTarget.Contain) &&
          (alertKind === SecurityCaseTargetAlertKind.AtRisk ||
            alertKind === SecurityCaseTargetAlertKind.Missed)
        ) {
          await this.notifyTargetAlert({
            projectId,
            securityCaseId,
            target,
            alertKind,
          });
        }
        return;
      }
      case SecurityCaseNotificationKind.TaskAssigned: {
        const taskId: ObjectID | undefined = readId(data, "taskId");
        const userId: ObjectID | undefined = readId(data, "userId");

        if (taskId && userId) {
          await this.notifyTaskAssigned({
            projectId,
            securityCaseId,
            taskId,
            userId,
            actorUserId: readId(data, "actorUserId"),
          });
        }
        return;
      }
      case SecurityCaseNotificationKind.StepRegressed: {
        const stepKey: string | undefined = readText(data, "stepKey");

        if (stepKey) {
          await this.notifyStepRegressed({
            projectId,
            securityCaseId,
            stepKey,
            stepTitle: readText(data, "stepTitle") || "",
          });
        }
        return;
      }
      case SecurityCaseNotificationKind.AiHandedOff: {
        const reason: string | undefined = readText(data, "reason");

        if (isSecurityCaseHandOffReason(reason)) {
          await this.notifyAiHandedOff({
            projectId,
            securityCaseId,
            reason,
          });
        }
        return;
      }
      default:
        logger.warn(
          `SecurityCaseNotifications: a notification job of an unknown kind (${String(data["kind"])}) was dropped.`,
        );
    }
  }

  // ---------- A case at somebody's priority ----------

  @CaptureSpan()
  public static async notifyPriorityReached(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    actorUserId?: ObjectID | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    // Held while OneUptime AI responds first (#10353): its end tells people, or does not.
    if (securityCase.aiHoldOutcome === SecurityCaseAiHoldOutcome.Holding) {
      return [];
    }

    const values: ProjectSecurityCaseValues =
      await SecurityCaseValues.getForProject(data.projectId);

    // Its hold ended, and nobody was told about the case yet: as the end calls for.
    if (
      securityCase.aiHoldOutcome &&
      !securityCase.notifiedSecurityCasePriorityId
    ) {
      return await this.notifyAiHoldEnded({
        securityCase,
        values,
        actorUserId: data.actorUserId,
      });
    }

    const priority: SecurityCasePriority | null = SecurityCasePriorities.find(
      values.priorities,
      securityCase.securityCasePriorityId,
    );

    if (
      !priority?.id ||
      SecurityCaseStatuses.isClosed(
        values.statuses,
        securityCase.securityCaseStatusId,
      )
    ) {
      return [];
    }

    // A priority the project no longer has reads as nothing told yet.
    const notifiedPriority: SecurityCasePriority | null =
      SecurityCasePriorities.find(
        values.priorities,
        securityCase.notifiedSecurityCasePriorityId,
      );

    if (
      !SecurityCasePriorities.isMoreUrgent(
        values.priorities,
        priority.id,
        notifiedPriority?.id,
      )
    ) {
      return [];
    }

    const priorityName: string = priority.name || "";

    // What people were told as read, before this worker claims the rise.
    const toldAtId: ObjectID | null =
      securityCase.notifiedSecurityCasePriorityId || null;

    /*
     * Claimed in one compare-and-set from what was read: of two workers
     * handed the same rise (the case opened and rose in one batch), one tells
     * people and the other finds nothing new.
     */
    const isClaimed: boolean =
      await SecurityCaseService.compareAndSetColumnsByIdWithoutHooks({
        id: data.securityCaseId,
        data: {
          notifiedSecurityCasePriorityId: priority.id,
        },
        expectedData: {
          notifiedSecurityCasePriorityId: toldAtId as unknown as ObjectID,
        },
        skipUpdateDateColumn: true,
      });

    if (!isClaimed) {
      return [];
    }

    // Told about at no priority yet: news of a case that just opened.
    const isNew: boolean =
      !toldAtId &&
      Boolean(securityCase.createdAt) &&
      OneUptimeDate.getCurrentDate().getTime() -
        new Date(securityCase.createdAt!).getTime() <
        NEW_CASE_WINDOW_MS;

    const facts: SecurityCaseMessageFacts = await this.getFacts(
      securityCase,
      values,
    );

    // Whose chosen priority the case reaches now, and not before.
    const members: Array<SecurityCaseRecipient> = (
      await this.getProjectMembers(data.projectId)
    ).filter((member: SecurityCaseRecipient): boolean => {
      return !data.actorUserId || !member.userId.equals(data.actorUserId);
    });

    const settings: Map<string, UserNotificationSetting> =
      await this.getSettings({
        projectId: data.projectId,
        eventType:
          NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
        userIds: members.map((member: SecurityCaseRecipient): ObjectID => {
          return member.userId;
        }),
      });

    const minimums: Map<string, SecurityCasePriority> = new Map();
    const reached: Array<SecurityCaseRecipient> = [];
    const defaultMinimum: SecurityCasePriority | null =
      readSecurityCaseNotificationMinimum(values.priorities, null);

    for (const member of members) {
      const setting: UserNotificationSetting | undefined = settings.get(
        member.userId.toString(),
      );

      // Someone who switched every channel off is not asked about.
      if (
        setting &&
        !this.hasChannelOn(
          setting,
          NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
        )
      ) {
        continue;
      }

      const minimum: SecurityCasePriority | null =
        readSecurityCaseNotificationMinimum(
          values.priorities,
          setting?.minimumSecurityCasePriorityId,
        );

      if (
        minimum &&
        reachesNotificationPriorityNow({
          priorities: values.priorities,
          priorityId: priority.id,
          notifiedPriorityId: notifiedPriority?.id,
          minimumId: minimum.id,
        })
      ) {
        minimums.set(member.userId.toString(), minimum);
        reached.push(member);
      }
    }

    const recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: reached,
    });

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      message: (recipient: SecurityCaseRecipient): SecurityCaseMessage => {
        const minimum: SecurityCasePriority | null =
          minimums.get(recipient.userId.toString()) || defaultMinimum;

        return buildPriorityReachedMessage({
          facts,
          isNew,
          minimum: minimum
            ? getChosenPriorityChoice({
                priorities: values.priorities,
                minimum,
              })
            : {
                name: priorityName,
                kind: SecurityCaseNotificationChoiceKind.AndAbove,
              },
        });
      },
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: isNew
        ? mdText`🔔 Notified ${people(notified.length)} of this new **${priorityName}** case.`
        : mdText`🔔 Notified ${people(notified.length)} that this case is now **${priorityName}**.`,
      displayColor: Gray500,
    });

    await this.postToChannels({
      facts,
      updateKind: NotificationRuleUpdateKind.PriorityReached,
      markdown: buildChannelMarkdown({
        headline: isNew
          ? mdText`🛡️ **New ${priorityName} security case**`
          : mdText`🚩 **Security case is now ${priorityName}**`,
        facts,
      }),
      notificationText: isNew
        ? `New ${priorityName} security case ${facts.number}: ${facts.title}`
        : `Security case ${facts.number} is now ${priorityName}: ${facts.title}`,
    });

    return notified;
  }

  // ---------- A case OneUptime AI responded first to ----------

  /*
   * ONEUPTIME AI'S HOLD OF A NEW CASE ENDED (#10353): the notice people were
   * held from, as the end calls for. Claimed as a rise is - one
   * compare-and-set from nobody told - so the notice queued when the case
   * opened and the one the hold's end queued send it once between them.
   *
   *   - Resolved, nobody alerted: the case's channels get one summary of
   *     what was done, and no person is told.
   *   - A person took the case: they have it, and nobody else is told. The
   *     channels hear of the new case, and that a person took it.
   *   - People alerted: those told about cases at its priority get the new
   *     case's notice, saying why now and what OneUptime AI already did.
   *     When OneUptime AI handed the case over, the people on the case who
   *     are not among them get its hand-off notice, as SecurityCaseHandOff
   *     tells them of a case it did not hold. The channels get the new case
   *     with the same why - those that post OneUptime AI's hand-offs too,
   *     for a hand-off.
   *
   * Nobody is told about what they did themselves: whoever pressed Page now
   * or took the case.
   */
  private static async notifyAiHoldEnded(data: {
    securityCase: SecurityCase;
    values: ProjectSecurityCaseValues;
    actorUserId?: ObjectID | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    const { securityCase, values } = data;
    const projectId: ObjectID = securityCase.projectId!;
    const securityCaseId: ObjectID = securityCase.id!;
    const outcome: SecurityCaseAiHoldOutcome =
      securityCase.aiHoldOutcome as SecurityCaseAiHoldOutcome;
    const priority: SecurityCasePriority | null = SecurityCasePriorities.find(
      values.priorities,
      securityCase.securityCasePriorityId,
    );

    if (!priority?.id) {
      return [];
    }

    const isClaimed: boolean =
      await SecurityCaseService.compareAndSetColumnsByIdWithoutHooks({
        id: securityCaseId,
        data: {
          notifiedSecurityCasePriorityId: priority.id,
        },
        expectedData: {
          notifiedSecurityCasePriorityId: null as unknown as ObjectID,
        },
        skipUpdateDateColumn: true,
      });

    if (!isClaimed) {
      return [];
    }

    const facts: SecurityCaseMessageFacts = await this.getFacts(
      securityCase,
      values,
    );
    const work: SecurityCaseAiHoldWork = await this.readAiHoldWork({
      projectId,
      securityCaseId,
      isResolved: outcome === SecurityCaseAiHoldOutcome.Resolved,
    });
    const aiName: string = `${ProductBrandingText.getProductName()} AI`;
    const priorityName: string = priority.name || "";
    const isClosed: boolean = SecurityCaseStatuses.isClosed(
      values.statuses,
      securityCase.securityCaseStatusId,
    );

    if (outcome === SecurityCaseAiHoldOutcome.Resolved) {
      const until: Date | undefined = isClosed
        ? securityCase.closedAt
        : securityCase.containedAt;
      const lines: { headline: string; facts: Array<string> } =
        buildAiHoldResolvedLines({
          aiName,
          caseNumber: facts.number,
          isWorkedByAi: Boolean(securityCase.aiTookCaseAt),
          isClosed,
          tookMs:
            until && securityCase.createdAt
              ? new Date(until).getTime() -
                new Date(securityCase.createdAt).getTime()
              : null,
          blocks: work.blocks,
          destinations: work.destinations,
          actions: work.actions,
          isNothingThrough: work.isNothingThrough,
        });

      await this.postToChannels({
        facts,
        updateKind: NotificationRuleUpdateKind.PriorityReached,
        markdown: buildChannelMarkdown({
          headline: buildAiHoldResolvedMarkdown(lines),
          facts,
        }),
        notificationText: lines.headline,
      });

      return [];
    }

    const personName: string | undefined = securityCase.aiHoldEndedByUserId
      ? await this.getActorName(securityCase.aiHoldEndedByUserId)
      : undefined;
    const reason: string = describeAiHoldEnd({
      outcome,
      aiName,
      handOffReason: securityCase.aiHandOffReason || null,
      asked: describeAiHoldAsked(work.actions),
      aiVerdict: securityCase.aiVerdict || null,
      heldMinutes: getHeldMinutes({
        openedAt: securityCase.createdAt,
        endedAt: securityCase.aiHoldEndedAt,
      }),
      priorityName,
      personName,
    });
    const done: Array<string> = describeAiHoldDone(work.actions);
    const notificationText: string = `New ${priorityName} security case ${facts.number}: ${facts.title}`;

    if (outcome === SecurityCaseAiHoldOutcome.TakenByPerson) {
      await this.postToChannels({
        facts,
        updateKind: NotificationRuleUpdateKind.PriorityReached,
        markdown: buildChannelMarkdown({
          headline: mdText`🛡️ **New ${priorityName} security case.** ${reason}`,
          facts,
        }),
        notificationText,
      });

      return [];
    }

    if (!isSecurityCaseAiHoldAlerting(outcome) || isClosed) {
      return [];
    }

    const isHandedOff: boolean = isSecurityCaseAiHoldHandedOff(outcome);
    const notToTell: Array<string> = [
      data.actorUserId,
      securityCase.aiHoldEndedByUserId,
    ]
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      })
      .map((id: ObjectID): string => {
        return id.toString();
      });
    const isToBeTold: (person: SecurityCaseRecipient) => boolean = (
      person: SecurityCaseRecipient,
    ): boolean => {
      return !notToTell.includes(person.userId.toString());
    };

    const watchers: {
      people: Array<SecurityCaseRecipient>;
      minimums: Map<string, SecurityCasePriority>;
    } = await this.getPriorityWatchers({
      projectId,
      priorityId: securityCase.securityCasePriorityId,
      priorities: values.priorities,
    });
    const defaultMinimum: SecurityCasePriority | null =
      readSecurityCaseNotificationMinimum(values.priorities, null);

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients: await this.whoCanRead({
        projectId,
        securityCaseId,
        people: watchers.people.filter(isToBeTold),
      }),
      message: (recipient: SecurityCaseRecipient): SecurityCaseMessage => {
        const minimum: SecurityCasePriority | null =
          watchers.minimums.get(recipient.userId.toString()) || defaultMinimum;

        return buildPriorityReachedMessage({
          facts,
          isNew: true,
          minimum: minimum
            ? getChosenPriorityChoice({
                priorities: values.priorities,
                minimum,
              })
            : {
                name: priorityName,
                kind: SecurityCaseNotificationChoiceKind.AndAbove,
              },
          aiHold: { reason, done },
        });
      },
    });

    let toldOnCase: Array<SecurityCaseRecipient> = [];

    if (isHandedOff) {
      const watcherIds: Set<string> = new Set<string>(
        watchers.people.map((person: SecurityCaseRecipient): string => {
          return person.userId.toString();
        }),
      );

      toldOnCase = await this.sendToPeople({
        facts,
        recipients: await this.whoCanRead({
          projectId,
          securityCaseId,
          people: (await this.getPeopleOnCase(securityCase)).filter(
            (person: SecurityCaseRecipient): boolean => {
              return (
                isToBeTold(person) && !watcherIds.has(person.userId.toString())
              );
            },
          ),
        }),
        message: (): SecurityCaseMessage => {
          return buildAiHandedOffMessage({ facts, reason, isOnCase: true });
        },
      });
    }

    await this.recordInFeed({
      facts,
      notified: [...notified, ...toldOnCase],
      feedInfo: mdText`🔔 Notified ${people(notified.length + toldOnCase.length)} of this new **${priorityName}** case, which ${aiName} held while it responded first.`,
      displayColor: Yellow500,
    });

    await this.postToChannels({
      facts,
      updateKind: isHandedOff
        ? [
            NotificationRuleUpdateKind.PriorityReached,
            NotificationRuleUpdateKind.AI,
          ]
        : NotificationRuleUpdateKind.PriorityReached,
      markdown: buildChannelMarkdown({
        headline: buildAiHoldAlertMarkdown({ priorityName, reason, done }),
        facts,
      }),
      notificationText,
    });

    return [...notified, ...toldOnCase];
  }

  /*
   * What was done on a held case, for its summary or its notice: OneUptime
   * AI's log of the case, and - for a summary - the blocks the case made,
   * where the project's blocklist is enforced, and whether OneUptime saw
   * every request from the case's addresses turned away. OneUptime's own
   * records only: never the triage's report (SubjectReadersOnlyGuard).
   * Never throws: what cannot be read is left out, and people are still
   * told.
   */
  private static async readAiHoldWork(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    isResolved: boolean;
  }): Promise<SecurityCaseAiHoldWork> {
    const work: SecurityCaseAiHoldWork = {
      actions: [],
      blocks: [],
      destinations: [],
      isNothingThrough: false,
    };

    try {
      const rows: Array<SecurityCaseAiAction> =
        await SecurityCaseAiActionService.findBy({
          query: {
            projectId: data.projectId,
            securityCaseId: data.securityCaseId,
          },
          select: {
            _id: true,
            kind: true,
            status: true,
            target: true,
            evidence: true,
          },
          sort: { createdAt: SortOrder.Ascending },
          skip: 0,
          limit: AI_HOLD_ACTIONS_READ_LIMIT,
          props: { isRoot: true },
        });

      work.actions = rows
        .filter((row: SecurityCaseAiAction): boolean => {
          return Boolean(row.kind && row.status);
        })
        .map((row: SecurityCaseAiAction): SecurityCaseAiHoldAction => {
          return {
            kind: row.kind!,
            status: row.status!,
            target: row.target || undefined,
            verdict:
              readSecurityCaseAiActionEvidence(row.evidence).verdict ||
              undefined,
          };
        });

      if (!data.isResolved) {
        return work;
      }

      const blocks: Array<SecurityBlock> = await SecurityBlockService.findBy({
        query: {
          projectId: data.projectId,
          securityCaseId: data.securityCaseId,
        },
        select: { _id: true, value: true, createdAt: true, expiresAt: true },
        sort: { createdAt: SortOrder.Ascending },
        skip: 0,
        limit: AI_HOLD_BLOCKS_READ_LIMIT,
        props: { isRoot: true },
      });

      work.blocks = blocks
        .filter((block: SecurityBlock): boolean => {
          return Boolean(block.value);
        })
        .map((block: SecurityBlock): SecurityCaseAiHoldBlock => {
          return {
            value: block.value!,
            createdAt: block.createdAt ? new Date(block.createdAt) : undefined,
            expiresAt: block.expiresAt ? new Date(block.expiresAt) : null,
          };
        });

      if (work.blocks.length > 0) {
        work.destinations = (
          await SecurityBlockDestinations.findForProject(data.projectId)
        ).destinations.map((destination: SecurityBlockDestination): string => {
          return destination.name;
        });
      }

      const checks: Array<SecurityCaseStepCheck> =
        await SecurityCaseStepCheckService.findBy({
          query: {
            projectId: data.projectId,
            securityCaseId: data.securityCaseId,
          },
          select: { _id: true, stepKey: true, state: true },
          skip: 0,
          limit: AI_HOLD_CHECKS_READ_LIMIT,
          props: { isRoot: true },
        });
      const requests: Array<SecurityCaseStepCheck> = checks.filter(
        (check: SecurityCaseStepCheck): boolean => {
          return isResponseStepOfKind(
            check.stepKey || "",
            RESPONSE_STEP_KINDS.requests,
          );
        },
      );

      work.isNothingThrough =
        requests.length > 0 &&
        requests.every((check: SecurityCaseStepCheck): boolean => {
          return check.state === SecurityCaseStepCheckState.Verified;
        });
    } catch (error) {
      logger.error(
        `SecurityCaseNotifications: could not read what was done on held case ${data.securityCaseId.toString()}:`,
      );
      logger.error(error);
    }

    return work;
  }

  // The people on the case: its team's members, and its assignee.
  private static async getPeopleOnCase(
    securityCase: SecurityCase,
  ): Promise<Array<SecurityCaseRecipient>> {
    const onCase: Array<SecurityCaseRecipient> = [];

    if (securityCase.assignedToTeamId && securityCase.projectId) {
      onCase.push(
        ...(await this.getTeamMembers(
          securityCase.projectId,
          securityCase.assignedToTeamId,
        )),
      );
    }

    if (securityCase.assignedToUserId) {
      const assignee: SecurityCaseRecipient | null = await this.getUser(
        securityCase.assignedToUserId,
      );

      if (assignee) {
        onCase.push(assignee);
      }
    }

    return onCase;
  }

  // ---------- A case assigned ----------

  @CaptureSpan()
  public static async notifyAssigned(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    userId?: ObjectID | undefined;
    teamId?: ObjectID | undefined;
    actorUserId?: ObjectID | undefined;
    playbookName?: string | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    /*
     * Told only while it is still theirs: a case handed on again a moment
     * later is the next person's news, not this one's.
     */
    const userId: ObjectID | undefined =
      data.userId &&
      securityCase.assignedToUserId &&
      securityCase.assignedToUserId.equals(data.userId)
        ? data.userId
        : undefined;
    const teamId: ObjectID | undefined =
      data.teamId &&
      securityCase.assignedToTeamId &&
      securityCase.assignedToTeamId.equals(data.teamId)
        ? data.teamId
        : undefined;

    if (!userId && !teamId) {
      return [];
    }

    const facts: SecurityCaseMessageFacts = await this.getFacts(securityCase);
    const teamName: string | undefined = teamId
      ? await this.getTeamName(teamId)
      : undefined;
    const assignedBy: string | undefined = data.playbookName
      ? `Playbook ${data.playbookName}`
      : data.actorUserId
        ? await this.getActorName(data.actorUserId)
        : undefined;

    const byUserId: Map<
      string,
      { recipient: SecurityCaseRecipient; viaTeam: boolean }
    > = new Map();

    if (teamId) {
      for (const member of await this.getTeamMembers(data.projectId, teamId)) {
        byUserId.set(member.userId.toString(), {
          recipient: member,
          viaTeam: true,
        });
      }
    }

    if (userId) {
      const user: SecurityCaseRecipient | null = await this.getUser(userId);

      if (user) {
        byUserId.set(user.userId.toString(), {
          recipient: user,
          viaTeam: false,
        });
      }
    }

    if (data.actorUserId) {
      byUserId.delete(data.actorUserId.toString());
    }

    const recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: Array.from(byUserId.values()).map(
        (entry: {
          recipient: SecurityCaseRecipient;
          viaTeam: boolean;
        }): SecurityCaseRecipient => {
          return entry.recipient;
        },
      ),
    });

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      message: (recipient: SecurityCaseRecipient): SecurityCaseMessage => {
        return buildAssignedMessage({
          facts,
          teamName: byUserId.get(recipient.userId.toString())?.viaTeam
            ? teamName
            : undefined,
          assignedBy,
        });
      },
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: teamName
        ? mdText`🔔 Notified ${people(notified.length)} that this case is assigned to them or to **${teamName}**.`
        : mdText`🔔 Notified ${people(notified.length)} that this case is assigned to them.`,
      displayColor: Gray500,
    });

    await this.postToChannels({
      facts,
      updateKind: NotificationRuleUpdateKind.Assigned,
      markdown: buildChannelMarkdown({
        headline: mdText`👤 **Security case assigned to ${facts.assignee}**`,
        facts,
      }),
      notificationText: `Security case ${facts.number} assigned to ${facts.assignee}: ${facts.title}`,
    });

    return notified;
  }

  // ---------- A step waiting for approval ----------

  @CaptureSpan()
  public static async notifyApprovalRequested(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    runId: ObjectID;
  }): Promise<Array<SecurityCaseRecipient>> {
    const run: SecurityPlaybookRun | null =
      await SecurityPlaybookRunService.findOneBy({
        query: {
          _id: data.runId,
          projectId: data.projectId,
        },
        select: SecurityPlaybookApprovalReader.RUN_SELECT,
        props: {
          isRoot: true,
        },
      });

    // Somebody decided already, or the run was cancelled.
    if (!run || run.status !== SecurityPlaybookRunStatus.WaitingForApproval) {
      return [];
    }

    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    const facts: SecurityCaseMessageFacts = await this.getFacts(securityCase);
    const steps: Array<SecurityPlaybookStep> = this.readSteps(run.steps);
    const stepIndex: number = run.currentStepIndex || 0;
    const stepDescription: string = describeStep(
      stepIndex + 1,
      steps[stepIndex],
    );
    const playbookName: string = run.playbookName || "Playbook";
    const startedBy: string = run.triggeredByUserId
      ? (await this.getActorName(run.triggeredByUserId)) || "By hand"
      : describeRunTrigger(run.trigger);
    // For a step that acts on users or hosts: the ones it would act on.
    const targets: Array<string> = (
      readStepResults(run.stepResults, steps)[stepIndex]?.targets || []
    )
      .filter((target: SecurityPlaybookTarget): boolean => {
        return target.state === SecurityPlaybookTargetState.Proposed;
      })
      .map((target: SecurityPlaybookTarget): string => {
        return target.value;
      });

    /*
     * Who may decide: whoever can read the case and move its runs along
     * (SecurityPlaybookRunAPI). The person who started the run by hand is
     * looking at it, and is not asked.
     */
    const approvePermissions: Array<Permission> =
      new SecurityPlaybookRun().getUpdatePermissions();
    const startedByUserId: ObjectID | undefined = run.triggeredByUserId;

    const onCase: Array<SecurityCaseRecipient> = [];

    if (securityCase.assignedToTeamId) {
      onCase.push(
        ...(await this.getTeamMembers(
          data.projectId,
          securityCase.assignedToTeamId,
        )),
      );
    }

    if (securityCase.assignedToUserId) {
      const assignee: SecurityCaseRecipient | null = await this.getUser(
        securityCase.assignedToUserId,
      );

      if (assignee) {
        onCase.push(assignee);
      }
    }

    const notStarter: (person: SecurityCaseRecipient) => boolean = (
      person: SecurityCaseRecipient,
    ): boolean => {
      return !startedByUserId || !person.userId.equals(startedByUserId);
    };

    let isOnCase: boolean = true;
    let recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: this.uniquePeople(onCase).filter(notStarter),
      alsoHolding: approvePermissions,
    });

    if (recipients.length === 0) {
      isOnCase = false;
      recipients = await this.whoCanRead({
        projectId: data.projectId,
        securityCaseId: data.securityCaseId,
        people: (await this.getProjectMembers(data.projectId)).filter(
          notStarter,
        ),
        alsoHolding: approvePermissions,
      });
    }

    /*
     * The approval as its messages say it: what the step does, to what,
     * why, who asked, the evidence and what can be undone. When it cannot
     * be read, the notices go out as they always did, without buttons.
     */
    const approval: SecurityPlaybookApprovalRead | null =
      await this.readApproval({ projectId: data.projectId, run });
    const approvalUrl: string = approval?.ask.caseUrl || facts.url;
    const evidence: SecurityPlaybookApprovalEmailEvidence | undefined = approval
      ? getApprovalEmailEvidence(approval.ask)
      : undefined;

    // Each approver's own chat message is in the language on their account.
    const languages: Map<string, string> = new Map<string, string>();

    if (approval) {
      for (const recipient of recipients) {
        languages.set(
          recipient.userId.toString(),
          await UserLanguage.getLanguage(recipient.userId),
        );
      }
    }

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      url: approvalUrl,
      runId: data.runId,
      message: (): SecurityCaseMessage => {
        return buildApprovalRequestedMessage({
          facts,
          playbookName,
          stepDescription,
          startedBy,
          isOnCase,
          targets,
          evidence,
          approvalUrl,
        });
      },
      workspaceMessage: approval
        ? (recipient: SecurityCaseRecipient): SecurityCaseWorkspaceMessage => {
            return SecurityCaseNotifications.getApprovalDirectMessage({
              approval,
              recipient,
              language:
                languages.get(recipient.userId.toString()) ||
                DEFAULT_READER_LANGUAGE,
            });
          }
        : undefined,
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: mdText`🔔 Asked ${people(notified.length)} to approve ${stepDescription} of playbook **${playbookName}**.`,
      displayColor: Yellow500,
    });

    /*
     * The channels and chats the case's Security Case rules name for
     * approvals get the approval with its buttons, kept so every copy says
     * who decided (WorkspaceSecurityPlaybookApprovalMessages).
     */
    if (approval) {
      try {
        await WorkspaceSecurityPlaybookApprovalMessages.postToChannels({
          read: approval,
        });
      } catch (error) {
        logger.error(
          `SecurityCaseNotifications: could not post the approval of run ${data.runId.toString()} to Slack or Microsoft Teams:`,
        );
        logger.error(error);
      }

      return notified;
    }

    await this.postToChannels({
      facts,
      updateKind: NotificationRuleUpdateKind.ApprovalRequested,
      markdown: buildChannelMarkdown({
        headline: mdText`⏸️ **Approval needed**: playbook **${playbookName}** is waiting for someone to approve ${stepDescription}.`,
        facts,
      }),
      notificationText: `Approval needed on ${facts.number}: ${playbookName}, ${stepDescription}`,
    });

    return notified;
  }

  /*
   * The step's approval, read as its messages say it - null when it cannot
   * be read, logged: the people are still told.
   */
  private static async readApproval(data: {
    projectId: ObjectID;
    run: SecurityPlaybookRun;
  }): Promise<SecurityPlaybookApprovalRead | null> {
    try {
      return await SecurityPlaybookApprovalReader.read({
        projectId: data.projectId,
        runId: data.run.id!,
        run: data.run,
      });
    } catch (error) {
      logger.error(
        `SecurityCaseNotifications: could not read the approval of run ${data.run.id?.toString()}:`,
      );
      logger.error(error);
      return null;
    }
  }

  /*
   * The approval in one approver's Slack and Microsoft Teams direct
   * messages, in their language, with its buttons, each copy kept as it
   * lands to say later who decided (WorkspaceSecurityPlaybookApprovalMessages).
   * Mattermost, which has no buttons for it, gets the notice as text.
   */
  public static getApprovalDirectMessage(data: {
    approval: SecurityPlaybookApprovalRead;
    recipient: SecurityCaseRecipient;
    language: string;
  }): SecurityCaseWorkspaceMessage {
    const slack: SecurityPlaybookApprovalMessage =
      WorkspaceSecurityPlaybookApproval.getMessage({
        ask: data.approval.ask,
        round: data.approval.round,
        workspaceType: WorkspaceType.Slack,
        language: data.language,
      });
    const teams: SecurityPlaybookApprovalMessage =
      WorkspaceSecurityPlaybookApproval.getMessage({
        ask: data.approval.ask,
        round: data.approval.round,
        workspaceType: WorkspaceType.MicrosoftTeams,
        language: data.language,
      });

    return {
      messageBlocks: [],
      messageBlocksByWorkspaceType: {
        [WorkspaceType.Slack]: slack.messageBlocks,
        [WorkspaceType.MicrosoftTeams]: teams.messageBlocks,
      },
      notificationText: slack.notificationText,
      onSent: async (sent: WorkspaceSentDirectMessage): Promise<void> => {
        await WorkspaceSecurityPlaybookApprovalMessages.keepDirectMessage({
          read: data.approval,
          userId: data.recipient.userId,
          language: data.language,
          messageBlocks:
            sent.workspaceType === WorkspaceType.MicrosoftTeams
              ? teams.messageBlocks
              : slack.messageBlocks,
          sent,
        });
      },
    };
  }

  // ---------- A response target about to be missed, or missed ----------

  @CaptureSpan()
  public static async notifyTargetAlert(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    target: SecurityCaseTarget;
    alertKind: SecurityCaseTargetAlertKind;
  }): Promise<Array<SecurityCaseRecipient>> {
    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    const values: ProjectSecurityCaseValues =
      await SecurityCaseValues.getForProject(data.projectId);
    const priority: SecurityCasePriority | null = SecurityCasePriorities.find(
      values.priorities,
      securityCase.securityCasePriorityId,
    );
    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * Read again as it is now: a case taken on, contained or closed since
     * the check, or whose due time moved with its priority, is not news.
     */
    const reading: SecurityCaseTargetReading = readSecurityCaseTarget({
      securityCase,
      target: data.target,
      priority,
      now,
    });
    const stillDue: boolean =
      data.alertKind === SecurityCaseTargetAlertKind.Missed
        ? reading.state === SecurityCaseTargetState.Missed
        : reading.state === SecurityCaseTargetState.AtRisk;

    if (!stillDue || !reading.dueAt) {
      return [];
    }

    const facts: SecurityCaseMessageFacts = await this.getFacts(
      securityCase,
      values,
    );

    // The people on the case: its assignee, and its team's members.
    const teamName: string | undefined = securityCase.assignedToTeamId
      ? await this.getTeamName(securityCase.assignedToTeamId)
      : undefined;
    const viaTeam: Set<string> = new Set();
    const onCase: Array<SecurityCaseRecipient> = [];

    if (securityCase.assignedToTeamId) {
      for (const member of await this.getTeamMembers(
        data.projectId,
        securityCase.assignedToTeamId,
      )) {
        viaTeam.add(member.userId.toString());
        onCase.push(member);
      }
    }

    if (securityCase.assignedToUserId) {
      const assignee: SecurityCaseRecipient | null = await this.getUser(
        securityCase.assignedToUserId,
      );

      if (assignee) {
        viaTeam.delete(assignee.userId.toString());
        onCase.push(assignee);
      }
    }

    let isOnCase: boolean = true;
    let minimums: Map<string, SecurityCasePriority> = new Map();
    let recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: onCase,
    });

    if (onCase.length === 0) {
      // Nobody on it: the people told about cases at its priority.
      isOnCase = false;

      const watchers: {
        people: Array<SecurityCaseRecipient>;
        minimums: Map<string, SecurityCasePriority>;
      } = await this.getPriorityWatchers({
        projectId: data.projectId,
        priorityId: securityCase.securityCasePriorityId,
        priorities: values.priorities,
      });

      minimums = watchers.minimums;
      recipients = await this.whoCanRead({
        projectId: data.projectId,
        securityCaseId: data.securityCaseId,
        people: watchers.people,
      });
    }

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      message: (recipient: SecurityCaseRecipient): SecurityCaseMessage => {
        const minimum: SecurityCasePriority | undefined = minimums.get(
          recipient.userId.toString(),
        );

        return buildTargetAlertMessage({
          facts,
          target: data.target,
          alertKind: data.alertKind,
          dueAt: reading.dueAt!,
          targetInMinutes: reading.targetInMinutes,
          now,
          timezone: recipient.timezone,
          clockFormat: recipient.clockFormat,
          audience: {
            isOnCase,
            teamName: viaTeam.has(recipient.userId.toString())
              ? teamName
              : undefined,
            ...(minimum
              ? {
                  minimum: getChosenPriorityChoice({
                    priorities: values.priorities,
                    minimum,
                  }),
                }
              : {}),
          },
        });
      },
    });

    const verb: string = getTargetVerb(data.target);
    const isMissed: boolean =
      data.alertKind === SecurityCaseTargetAlertKind.Missed;

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: isMissed
        ? mdText`🔔 Notified ${people(notified.length)} that this case missed its **${verb}** target.`
        : mdText`🔔 Notified ${people(notified.length)} that this case is about to miss its **${verb}** target.`,
      displayColor: isMissed ? Red500 : Yellow500,
    });

    const timeLeft: string = describeTargetDuration(
      Math.max(1, Math.ceil((reading.dueAt.getTime() - now.getTime()) / 60000)),
    );

    await this.postToChannels({
      facts,
      updateKind: NotificationRuleUpdateKind.ResponseTargets,
      markdown: buildChannelMarkdown({
        headline: isMissed
          ? mdText`🚨 **Security case missed its ${verb} target**`
          : mdText`⏰ **Security case is about to miss its ${verb} target**: ${timeLeft} left.`,
        facts,
      }),
      notificationText: isMissed
        ? `Security case ${facts.number} missed its ${verb} target: ${facts.title}`
        : `Security case ${facts.number} is about to miss its ${verb} target: ${facts.title}`,
    });

    return notified;
  }

  /*
   * The project's members told about cases at `priorityId`: whose chosen
   * priority on their New Security Case setting it reaches, with that
   * choice. Anyone who switched every channel of it off is left out: they
   * asked to hear nothing about new cases.
   */
  private static async getPriorityWatchers(data: {
    projectId: ObjectID;
    priorityId: ObjectID | undefined;
    priorities: Array<SecurityCasePriority>;
  }): Promise<{
    people: Array<SecurityCaseRecipient>;
    minimums: Map<string, SecurityCasePriority>;
  }> {
    const members: Array<SecurityCaseRecipient> = await this.getProjectMembers(
      data.projectId,
    );
    const settings: Map<string, UserNotificationSetting> =
      await this.getSettings({
        projectId: data.projectId,
        eventType:
          NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
        userIds: members.map((member: SecurityCaseRecipient): ObjectID => {
          return member.userId;
        }),
      });

    const people: Array<SecurityCaseRecipient> = [];
    const minimums: Map<string, SecurityCasePriority> = new Map();

    for (const member of members) {
      const setting: UserNotificationSetting | undefined = settings.get(
        member.userId.toString(),
      );

      if (
        setting &&
        !this.hasChannelOn(
          setting,
          NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
        )
      ) {
        continue;
      }

      const minimum: SecurityCasePriority | null =
        readSecurityCaseNotificationMinimum(
          data.priorities,
          setting?.minimumSecurityCasePriorityId,
        );

      if (
        minimum &&
        SecurityCasePriorities.isAtLeast(
          data.priorities,
          data.priorityId,
          minimum.id,
        )
      ) {
        minimums.set(member.userId.toString(), minimum);
        people.push(member);
      }
    }

    return { people, minimums };
  }

  // ---------- A task handed to somebody ----------

  @CaptureSpan()
  public static async notifyTaskAssigned(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    taskId: ObjectID;
    userId: ObjectID;
    actorUserId?: ObjectID | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    if (data.actorUserId && data.actorUserId.equals(data.userId)) {
      return [];
    }

    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    const task: SecurityCaseTask | null =
      await SecurityCaseTaskService.findOneBy({
        query: {
          _id: data.taskId,
          projectId: data.projectId,
          securityCaseId: data.securityCaseId,
        },
        select: {
          _id: true,
          title: true,
          isDone: true,
          assignedToUserId: true,
        },
        props: {
          isRoot: true,
        },
      });

    /*
     * Told only while it is still theirs and still to do: a task handed on
     * again, or ticked off, a moment later is not news.
     */
    if (
      !task ||
      task.isDone ||
      !task.assignedToUserId ||
      !task.assignedToUserId.equals(data.userId)
    ) {
      return [];
    }

    const user: SecurityCaseRecipient | null = await this.getUser(data.userId);

    if (!user) {
      return [];
    }

    const recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: [user],
    });

    const facts: SecurityCaseMessageFacts = await this.getFacts(securityCase);
    const assignedBy: string | undefined = data.actorUserId
      ? await this.getActorName(data.actorUserId)
      : undefined;
    const taskTitle: string = task.title || "A task";

    // The case's Tasks page: where the email's button and the push open.
    const tasksUrl: string = URL.fromString(facts.url)
      .addRoute("/tasks")
      .toString();

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      url: tasksUrl,
      message: (): SecurityCaseMessage => {
        return buildTaskAssignedMessage({
          facts,
          taskTitle,
          assignedBy,
          tasksUrl,
        });
      },
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: mdText`🔔 Notified ${people(notified.length)} of the task **${taskTitle}**.`,
      displayColor: Gray500,
    });

    return notified;
  }

  // ---------- A step that stopped holding ----------

  @CaptureSpan()
  public static async notifyStepRegressed(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    stepKey: string;
    stepTitle: string;
  }): Promise<Array<SecurityCaseRecipient>> {
    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    const check: SecurityCaseStepCheck | null =
      await SecurityCaseStepCheckService.findOneBy({
        query: {
          projectId: data.projectId,
          securityCaseId: data.securityCaseId,
          stepKey: data.stepKey,
        },
        select: { _id: true, state: true, evidence: true },
        props: { isRoot: true },
      });
    const evidence: SecurityCaseStepCheckEvidence | null =
      readStepCheckEvidence(check?.evidence);

    // Read again as it is now: a step that holds again since is not news.
    if (
      !check ||
      check.state !== SecurityCaseStepCheckState.Regressed ||
      !evidence
    ) {
      return [];
    }

    const values: ProjectSecurityCaseValues =
      await SecurityCaseValues.getForProject(data.projectId);
    const facts: SecurityCaseMessageFacts = await this.getFacts(
      securityCase,
      values,
    );
    const onCase: Array<SecurityCaseRecipient> =
      await this.getPeopleOnCase(securityCase);

    const isOnCase: boolean = onCase.length > 0;
    const recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: isOnCase
        ? onCase
        : (
            await this.getPriorityWatchers({
              projectId: data.projectId,
              priorityId: securityCase.securityCasePriorityId,
              priorities: values.priorities,
            })
          ).people,
    });
    const english: ReturnType<typeof createTranslator> =
      createTranslator(undefined);

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      message: (recipient: SecurityCaseRecipient): SecurityCaseMessage => {
        return buildStepRegressedMessage({
          facts,
          line: wordStepCheckSentence({
            sentence: evidence.sentence,
            translator: english,
            /*
             * In the recipient's own time zone, as a due time is, and on
             * their clock (#11595): 24-hour on Automatic, as this line
             * always was.
             */
            writeMoment: (time: Date): WrittenMoment => {
              return writeMomentInTimezone({
                time,
                timezone: recipient.timezone || "UTC",
                use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(
                  recipient,
                  false,
                ),
              });
            },
          }),
          stepTitle: data.stepTitle,
          isOnCase,
        });
      },
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: mdText`🔔 Notified ${people(notified.length)} that a step of this case stopped holding.`,
      displayColor: Red500,
    });

    return notified;
  }

  /*
   * OneUptime AI handed the case to people (#10352): the people on the case
   * - its assignee and its team - or, when nobody is, those told about
   * cases at its priority, as they chose to be told; and the channels the
   * project's Security Case rules post OneUptime AI's updates to. Only while
   * the case is still handed over: a case somebody has picked up since is
   * not news.
   */
  @CaptureSpan()
  public static async notifyAiHandedOff(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    reason: SecurityCaseHandOffReason;
  }): Promise<Array<SecurityCaseRecipient>> {
    const securityCase: SecurityCase | null = await this.readCase(data);

    if (!securityCase || isSetupTestCase(securityCase)) {
      return [];
    }

    const values: ProjectSecurityCaseValues =
      await SecurityCaseValues.getForProject(data.projectId);
    const facts: SecurityCaseMessageFacts = await this.getFacts(
      securityCase,
      values,
    );
    const onCase: Array<SecurityCaseRecipient> = [];

    if (securityCase.assignedToTeamId) {
      onCase.push(
        ...(await this.getTeamMembers(
          data.projectId,
          securityCase.assignedToTeamId,
        )),
      );
    }

    if (securityCase.assignedToUserId) {
      const assignee: SecurityCaseRecipient | null = await this.getUser(
        securityCase.assignedToUserId,
      );

      if (assignee) {
        onCase.push(assignee);
      }
    }

    const isOnCase: boolean = onCase.length > 0;
    const recipients: Array<SecurityCaseRecipient> = await this.whoCanRead({
      projectId: data.projectId,
      securityCaseId: data.securityCaseId,
      people: isOnCase
        ? onCase
        : (
            await this.getPriorityWatchers({
              projectId: data.projectId,
              priorityId: securityCase.securityCasePriorityId,
              priorities: values.priorities,
            })
          ).people,
    });
    const reason: string = SECURITY_CASE_HAND_OFF_SENTENCES[data.reason];

    const notified: Array<SecurityCaseRecipient> = await this.sendToPeople({
      facts,
      recipients,
      message: (): SecurityCaseMessage => {
        return buildAiHandedOffMessage({ facts, reason, isOnCase });
      },
    });

    const aiName: string = `${ProductBrandingText.getProductName()} AI`;

    await this.postToChannels({
      facts,
      updateKind: NotificationRuleUpdateKind.AI,
      markdown: buildChannelMarkdown({
        facts,
        headline: mdText`🙋 **${aiName} handed this case to people.** ${reason}`,
      }),
      notificationText: `${aiName} handed ${facts.number} to people`,
    });

    await this.recordInFeed({
      facts,
      notified,
      feedInfo: mdText`🔔 Notified ${people(notified.length)} that ${aiName} handed this case to people.`,
      displayColor: Yellow500,
    });

    return notified;
  }

  // ---------- Who ----------

  /*
   * The people among `people` who can read the case - and, when given, hold
   * one of `alsoHolding` too - by the check their own read goes through:
   * their roles, the labels those are limited to, and their blocks. Anyone
   * who has left the project reads nothing.
   */
  public static async whoCanRead(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    people: Array<SecurityCaseRecipient>;
    alsoHolding?: ReadonlyArray<Permission> | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    const readers: Array<SecurityCaseRecipient> = [];

    for (const person of this.uniquePeople(data.people)) {
      if (
        await this.canReadCase({
          userId: person.userId,
          projectId: data.projectId,
          securityCaseId: data.securityCaseId,
          alsoHolding: data.alsoHolding,
        })
      ) {
        readers.push(person);
      }
    }

    return readers;
  }

  public static async canReadCase(data: {
    userId: ObjectID;
    projectId: ObjectID;
    securityCaseId: ObjectID;
    alsoHolding?: ReadonlyArray<Permission> | undefined;
  }): Promise<boolean> {
    try {
      const props: DatabaseCommonInteractionProps =
        await AccessTokenService.getDatabaseCommonInteractionPropsByUserAndProject(
          {
            userId: data.userId,
            projectId: data.projectId,
          },
        );

      if (!CallerPermission.isProjectMember(props, data.projectId)) {
        return false;
      }

      // The cheap half first: a role that can read cases at all.
      if (
        !CallerPermission.holdsAnyOf(
          props,
          new SecurityCase().getReadPermissions(),
          { projectId: data.projectId },
        )
      ) {
        return false;
      }

      if (
        data.alsoHolding &&
        !CallerPermission.holdsAnyOf(props, data.alsoHolding, {
          projectId: data.projectId,
        })
      ) {
        return false;
      }

      // Then this case: a role limited to labels reads only cases with them.
      const found: SecurityCase | null = await SecurityCaseService.findOneBy({
        query: {
          _id: data.securityCaseId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
        },
        props,
      });

      return Boolean(found);
    } catch (error) {
      if (!(error instanceof NotAuthorizedException)) {
        logger.error(
          `SecurityCaseNotifications: could not tell whether user ${data.userId.toString()} can read case ${data.securityCaseId.toString()}:`,
        );
        logger.error(error);
      }

      return false;
    }
  }

  private static uniquePeople(
    people: Array<SecurityCaseRecipient>,
  ): Array<SecurityCaseRecipient> {
    const seen: Set<string> = new Set();

    return people.filter((person: SecurityCaseRecipient): boolean => {
      const key: string = person.userId.toString();

      if (seen.has(key)) {
        return false;
      }

      seen.add(key);
      return true;
    });
  }

  private static toRecipient(
    userId: ObjectID | undefined,
    user: User | undefined,
  ): SecurityCaseRecipient | null {
    if (!userId) {
      return null;
    }

    // Under the id it was read by: a membership's user carries none of its own.
    const account: User = new User(userId);

    if (user?.name) {
      account.name = user.name;
    }

    if (user?.email) {
      account.email = user.email;
    }

    return {
      userId,
      account,
      ...(user?.timezone ? { timezone: user.timezone } : {}),
      ...(user?.clockFormat ? { clockFormat: user.clockFormat } : {}),
    };
  }

  // Every member of the project who has accepted their invitation, once each.
  private static async getProjectMembers(
    projectId: ObjectID,
  ): Promise<Array<SecurityCaseRecipient>> {
    const members: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        projectId,
        hasAcceptedInvitation: true,
      },
      select: {
        userId: true,
        user: {
          name: true,
          email: true,
          // Their zone and clock, for every time a message writes them (#11595).
          timezone: true,
          clockFormat: true,
        },
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    return this.uniquePeople(
      members
        .map((member: TeamMember): SecurityCaseRecipient | null => {
          return this.toRecipient(member.userId, member.user);
        })
        .filter((recipient: SecurityCaseRecipient | null): boolean => {
          return Boolean(recipient);
        }) as Array<SecurityCaseRecipient>,
    );
  }

  private static async getTeamMembers(
    projectId: ObjectID,
    teamId: ObjectID,
  ): Promise<Array<SecurityCaseRecipient>> {
    const members: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        projectId,
        teamId,
        hasAcceptedInvitation: true,
      },
      select: {
        userId: true,
        user: {
          name: true,
          email: true,
          // Their zone and clock, for every time a message writes them (#11595).
          timezone: true,
          clockFormat: true,
        },
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    return this.uniquePeople(
      members
        .map((member: TeamMember): SecurityCaseRecipient | null => {
          return this.toRecipient(member.userId, member.user);
        })
        .filter((recipient: SecurityCaseRecipient | null): boolean => {
          return Boolean(recipient);
        }) as Array<SecurityCaseRecipient>,
    );
  }

  private static async getUser(
    userId: ObjectID,
  ): Promise<SecurityCaseRecipient | null> {
    const user: User | null = await UserService.findOneById({
      id: userId,
      select: {
        name: true,
        email: true,
        timezone: true,
        clockFormat: true,
      },
      props: {
        isRoot: true,
      },
    });

    return user ? this.toRecipient(userId, user) : null;
  }

  /*
   * Who did something to a case - assigned it, handed somebody a task,
   * started a playbook by hand - as a message about it names them: a person
   * who acted is a member, named by their name, else the part of their
   * address before the "@" (FeedPersonName.getMemberName, #10681). Never
   * their address: an approval's email goes to every approver. Undefined
   * for somebody who is gone.
   */
  private static async getActorName(
    userId: ObjectID,
  ): Promise<string | undefined> {
    const actor: SecurityCaseRecipient | null = await this.getUser(userId);

    if (!actor) {
      return undefined;
    }

    return (
      FeedPersonName.getMemberName({
        name: actor.account.name,
        email: actor.account.email,
      }) || undefined
    );
  }

  /*
   * Whom a case is assigned to, as every message about it names them - its
   * channels' posts, and the emails to everybody told about it
   * (FeedPersonName, #10681): someone only invited by the name typed with
   * their invitation, else "someone who hasn't joined the project yet",
   * never by their account's own name (#9823); a member by their name, else
   * the part of their address before the "@". Never an address. Empty for a
   * person who is gone.
   */
  private static async getAssigneeName(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Promise<string> {
    return await FeedPersonName.getText({
      userId: data.userId,
      projectId: data.projectId,
    });
  }

  private static async getTeamName(teamId: ObjectID): Promise<string> {
    const team: Team | null = await TeamService.findOneById({
      id: teamId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    return team?.name || "a team";
  }

  // The people's settings for one event, by user.
  private static async getSettings(data: {
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
    userIds: Array<ObjectID>;
  }): Promise<Map<string, UserNotificationSetting>> {
    const settings: Map<string, UserNotificationSetting> = new Map();

    if (data.userIds.length === 0) {
      return settings;
    }

    const rows: Array<UserNotificationSetting> =
      await UserNotificationSettingService.findBy({
        query: {
          projectId: data.projectId,
          eventType: data.eventType,
          userId: QueryHelper.any(data.userIds),
        },
        select: {
          userId: true,
          minimumSecurityCasePriorityId: true,
          alertByEmail: true,
          alertBySMS: true,
          alertByCall: true,
          alertByPush: true,
          alertByWhatsApp: true,
          alertByTelegram: true,
          alertBySlack: true,
          alertByMicrosoftTeams: true,
          alertByMattermost: true,
          alertByWebhook: true,
          alertByCustomChannel: true,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    for (const row of rows) {
      if (row.userId) {
        settings.set(row.userId.toString(), row);
      }
    }

    return settings;
  }

  /*
   * Whether the setting has a channel on that can send its event. WhatsApp
   * switched on for an event it has no approved template for - every
   * security case event - sends nothing (Types/WhatsApp/WhatsAppEventTemplates,
   * #9715), so a person whose only switch is that one is told nothing, and
   * is not counted as told.
   */
  private static hasChannelOn(
    setting: UserNotificationSetting,
    eventType: NotificationSettingEventType,
  ): boolean {
    return Boolean(
      setting.alertByEmail ||
        setting.alertBySMS ||
        setting.alertByCall ||
        setting.alertByPush ||
        (setting.alertByWhatsApp && hasWhatsAppTemplate(eventType)) ||
        setting.alertByTelegram ||
        setting.alertBySlack ||
        setting.alertByMicrosoftTeams ||
        setting.alertByMattermost ||
        setting.alertByWebhook ||
        setting.alertByCustomChannel,
    );
  }

  // ---------- What ----------

  private static async readCase(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
  }): Promise<SecurityCase | null> {
    return await SecurityCaseService.findOneBy({
      query: {
        _id: data.securityCaseId,
        projectId: data.projectId,
      },
      select: {
        _id: true,
        projectId: true,
        caseNumberWithPrefix: true,
        title: true,
        description: true,
        securityCasePriorityId: true,
        notifiedSecurityCasePriorityId: true,
        securityCaseStatusId: true,
        source: true,
        entities: true,
        mitreTactics: true,
        detectionCount: true,
        assignedToUserId: true,
        assignedToTeamId: true,
        groupingKey: true,
        createdAt: true,
        // What its response targets are read from (SecurityCaseTargets).
        acknowledgedAt: true,
        containedAt: true,
        closedAt: true,
        acknowledgeDueAt: true,
        containDueAt: true,
        acknowledgeMissedAt: true,
        containMissedAt: true,
        // OneUptime AI responding first to it (#10353), and its work.
        aiHoldOutcome: true,
        aiHoldEndedAt: true,
        aiHoldEndedByUserId: true,
        aiHandOffReason: true,
        aiVerdict: true,
        aiTookCaseAt: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  private static readSteps(value: unknown): Array<SecurityPlaybookStep> {
    try {
      return parseSecurityPlaybookSteps(value);
    } catch {
      return [];
    }
  }

  public static async getFacts(
    securityCase: SecurityCase,
    projectValues?: ProjectSecurityCaseValues | undefined,
  ): Promise<SecurityCaseMessageFacts> {
    const projectId: ObjectID = securityCase.projectId!;
    const caseId: ObjectID = securityCase.id!;
    // The case's priority and status as the project names them now.
    const values: ProjectSecurityCaseValues =
      projectValues || (await SecurityCaseValues.getForProject(projectId));
    const priority: SecurityCasePriority | null = SecurityCasePriorities.find(
      values.priorities,
      securityCase.securityCasePriorityId,
    );
    const status: SecurityCaseStatus | null = SecurityCaseStatuses.find(
      values.statuses,
      securityCase.securityCaseStatusId,
    );

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    let assignee: string = "Unassigned";

    if (securityCase.assignedToUserId) {
      assignee =
        (await this.getAssigneeName({
          userId: securityCase.assignedToUserId,
          projectId: projectId,
        })) || assignee;
    } else if (securityCase.assignedToTeamId) {
      assignee = await this.getTeamName(securityCase.assignedToTeamId);
    }

    let descriptionHtml: string = "";

    try {
      descriptionHtml = securityCase.description?.trim()
        ? await Markdown.convertToHTML(
            securityCase.description,
            MarkdownContentType.Email,
          )
        : "";
    } catch (error) {
      // The rest of the message still goes.
      logger.error(error);
    }

    return {
      caseId,
      projectId,
      number: securityCase.caseNumberWithPrefix || "Case",
      title: securityCase.title || "Untitled case",
      priority: priority?.name || "",
      priorityColor: priority?.color || Gray500,
      isCritical: SecurityCasePriorities.isCritical(
        values.priorities,
        securityCase.securityCasePriorityId,
      ),
      status: status?.name || "",
      source: securityCase.source || "",
      assignee,
      entities: mergeSecurityEntities(
        (securityCase.entities || []) as unknown as Array<SecurityEntity>,
      ),
      mitreTactics: securityCase.mitreTactics || [],
      detectionCount: securityCase.detectionCount || 0,
      projectName: project?.name || "",
      url: (
        await SecurityCaseService.getCaseLinkInDashboard(projectId, caseId)
      ).toString(),
      descriptionHtml,
    };
  }

  // ---------- Sending ----------

  // Each person as they chose to hear; one person's failure is nobody else's.
  private static async sendToPeople(data: {
    facts: SecurityCaseMessageFacts;
    recipients: Array<SecurityCaseRecipient>;
    message: (recipient: SecurityCaseRecipient) => SecurityCaseMessage;
    // Where the push opens, when not the case's Overview: its Tasks page.
    url?: string | undefined;
    // The run a push is about, for the app to open its approval.
    runId?: ObjectID | undefined;
    /*
     * The person's own Slack and Microsoft Teams message, when the notice
     * has one of its own: an approval, with its buttons.
     */
    workspaceMessage?:
      | ((recipient: SecurityCaseRecipient) => SecurityCaseWorkspaceMessage)
      | undefined;
  }): Promise<Array<SecurityCaseRecipient>> {
    const notified: Array<SecurityCaseRecipient> = [];

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: data.recipients.map(
        (recipient: SecurityCaseRecipient): ObjectID => {
          return recipient.userId;
        },
      ),
    }).run(async (): Promise<void> => {
      for (const recipient of data.recipients) {
        try {
          const message: SecurityCaseMessage = data.message(recipient);

          // A member who joined before these events existed gets them now.
          await UserNotificationSettingService.addSecurityCaseNotificationSettings(
            recipient.userId,
            data.facts.projectId,
          );

          const emailEnvelope: EmailEnvelope = {
            templateType: message.templateType,
            vars: message.emailVars,
            subject: message.subject,
            isSubjectLiteral: true,
          };

          const sms: SMSMessage = {
            message: message.smsText,
          };

          const callMessage: CallRequestMessage = {
            data: [
              {
                sayMessage: message.callText,
              },
            ],
          };

          const pushMessage: PushNotificationMessage =
            PushNotificationUtil.createSecurityCaseNotification({
              title: message.pushTitle,
              body: message.pushBody,
              caseViewLink: data.url || data.facts.url,
              type: message.pushType,
              securityCaseId: data.facts.caseId.toString(),
              projectId: data.facts.projectId.toString(),
              requireInteraction: message.requireInteraction,
              ...(data.runId ? { runId: data.runId.toString() } : {}),
            });

          await UserNotificationSettingService.sendUserNotification({
            userId: recipient.userId,
            projectId: data.facts.projectId,
            eventType: message.eventType,
            emailEnvelope,
            smsMessage: sms,
            callRequestMessage: callMessage,
            pushNotificationMessage: pushMessage,
            ...(data.workspaceMessage
              ? { workspaceMessage: data.workspaceMessage(recipient) }
              : {}),
            securityCaseId: data.facts.caseId,
            forceImmediate: message.forceImmediate,
          });

          notified.push(recipient);
        } catch (error) {
          logger.error(
            `SecurityCaseNotifications: could not notify user ${recipient.userId.toString()} about case ${data.facts.caseId.toString()}:`,
          );
          logger.error(error);
        }
      }
    });

    return notified;
  }

  /*
   * The case's feed says who was told, one name each, as every feed entry
   * names people (FeedPersonName.readNames, #10681): a member by their name,
   * else the part of their address before the "@" - never their address,
   * which the list put after every name ("Ana Lee (ana@acme.com)"), and
   * the feed is read through the API and workflows. Who of them is only
   * invited is read once for them all. Nothing when nobody was told.
   */
  private static async recordInFeed(data: {
    facts: SecurityCaseMessageFacts;
    notified: Array<SecurityCaseRecipient>;
    feedInfo: MarkdownText;
    displayColor: Color;
  }): Promise<void> {
    if (data.notified.length === 0) {
      return;
    }

    const names: Map<string, string> = await FeedPersonName.readNames({
      users: data.notified.map((recipient: SecurityCaseRecipient): User => {
        return recipient.account;
      }),
      projectId: data.facts.projectId,
    });

    await SecurityCaseFeedService.createSecurityCaseFeedItem({
      projectId: data.facts.projectId,
      securityCaseId: data.facts.caseId,
      feedInfoInMarkdown: data.feedInfo.toString(),
      moreInformationInMarkdown: FeedMarkdown.bulletList(
        data.notified.map((recipient: SecurityCaseRecipient): MarkdownText => {
          return mdText`${names.get(recipient.userId.toString().toLowerCase()) || FEED_NOBODY_NAMED}`;
        }),
      ).toString(),
      eventType: SecurityCaseFeedEventType.Notification,
      displayColor: data.displayColor,
    });
  }

  /*
   * The channels and chats of the project's Security Case rules that match
   * the case as it is now and post this notice: a rule that chose its
   * notices on its Updates step posts only those (issue #7936), one saved
   * before posts every notice. Never throws: the people were told already.
   */
  private static async postToChannels(data: {
    facts: SecurityCaseMessageFacts;
    /*
     * Which notice it is, for the rules that choose theirs: a held case's
     * hand-off is a new case and OneUptime AI's hand-off at once, posted
     * where either is wanted.
     */
    updateKind: NotificationRuleUpdateKind | Array<NotificationRuleUpdateKind>;
    markdown: MarkdownText;
    notificationText: string;
  }): Promise<void> {
    try {
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: data.facts.projectId,
        notificationFor: {
          securityCaseId: data.facts.caseId,
        },
        feedInfoInMarkdown: data.markdown.toString(),
        notificationText: data.notificationText,
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: Array.isArray(data.updateKind)
            ? data.updateKind
            : [data.updateKind],
        },
      });
    } catch (error) {
      logger.error(
        `SecurityCaseNotifications: could not post case ${data.facts.caseId.toString()} to Slack or Microsoft Teams:`,
      );
      logger.error(error);
    }
  }
}
