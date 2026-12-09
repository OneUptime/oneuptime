import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import Markdown, { MarkdownContentType } from "../Types/Markdown";
import EmailColorUtil from "../../Utils/Email/EmailColorUtil";
import EmailPreheaderUtil from "../../Utils/Email/EmailPreheaderUtil";
import CallService from "./CallService";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentService from "./IncidentService";
import LinkedAffectedResources from "../Utils/AffectedResources/LinkedAffectedResources";
import SeriesLabelDisplay from "../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import IncidentSeverityService from "./IncidentSeverityService";
import MailService from "./MailService";
import ProjectCallSMSConfigService from "./ProjectCallSMSConfigService";
import ShortLinkService from "./ShortLinkService";
import SmsService from "./SmsService";
import TelegramService from "./TelegramService";
import WebhookService from "./WebhookService";
import WhatsAppService from "./WhatsAppService";
import UserEmailService from "./UserEmailService";
import UserCallService from "./UserCallService";
import UserPushService from "./UserPushService";
import UserSmsService from "./UserSmsService";
import UserTelegramService from "./UserTelegramService";
import UserSlackService from "./UserSlackService";
import UserMicrosoftTeamsService from "./UserMicrosoftTeamsService";
import UserMattermostService from "./UserMattermostService";
import UserWebhookService from "./UserWebhookService";
import CustomNotificationChannelService from "./CustomNotificationChannelService";
import GlobalConfigService from "./GlobalConfigService";
import { isPhoneNotificationMethodUsableForDelivery } from "../../Types/UserNotification/AdminPhoneVerificationPolicy";
import CustomNotificationChannelDeliveryService from "./CustomNotificationChannelDeliveryService";
import TeamService from "./TeamService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import OnCallDutyPolicyEscalationRuleService from "./OnCallDutyPolicyEscalationRuleService";
import UserService from "./UserService";
import CustomChannelActionToken from "../Utils/OnCall/CustomChannelActionToken";
import { getSendingWebhookMessage } from "../Utils/OnCall/OnCallNotificationStatus";
import {
  CUSTOM_CHANNEL_METHOD_LABEL,
  CustomChannelPerson,
  CustomChannelRecord,
  CustomChannelReference,
  buildCustomChannelPagePayload,
  getCustomChannelEventFor,
} from "../../Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import OneUptimeDate from "../../Types/Date";
import UserWhatsAppService from "./UserWhatsAppService";
import WorkspaceUserNotificationService from "./WorkspaceUserNotificationService";
import WorkspaceNotificationText from "../Utils/Workspace/WorkspaceNotificationText";
import ProjectService from "./ProjectService";
import UserNotificationRuleAdminService, {
  RuleColumnCarrier,
  NotificationMethodReference,
} from "./UserNotificationRuleAdminService";
import OnCallReadinessService, {
  ReadinessMethod,
  ReadinessMethodType,
  ReadinessStatus,
  ResponderSource,
  UserReadiness,
} from "./OnCallReadinessService";
import UserOnCallLogService from "./UserOnCallLogService";
import OnCallPolicyIncidentRole from "../Utils/OnCall/OnCallPolicyIncidentRole";
import OnCallRunOfAPage from "../Utils/OnCall/OnCallRunOfAPage";
import UserOnCallLogTimelineService from "./UserOnCallLogTimelineService";
import {
  whenNotificationRequestAnswers,
  whenNotificationRequestFails,
  whenSendFails,
} from "../Utils/OnCall/OnCallSendFailure";
import URL from "../../Types/API/URL";
import AuditLogAction from "../../Types/AuditLog/AuditLogAction";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CallRequest, { CallInLanguage } from "../../Types/Call/CallRequest";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import QueryHelper from "../Types/Database/QueryHelper";
import Sort from "../Types/Database/Sort";
import Dictionary from "../../Types/Dictionary";
import Email from "../../Types/Email";
import EmailMessage from "../../Types/Email/EmailMessage";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import NotificationRuleType from "../../Types/NotificationRule/NotificationRuleType";
import {
  isCriticalPushNotification,
  isPushNotificationLevel,
  PUSH_NOTIFICATION_LEVELS,
} from "../../Types/NotificationRule/PushNotificationLevel";
import {
  getRepeatEveryMinutes,
  isRepeatEveryMinutes,
  MAX_NOTIFICATION_REPEATS,
  NO_NOTIFICATION_REPEAT,
  REPEAT_EVERY_MINUTES_OPTIONS,
} from "../../Types/NotificationRule/NotificationRepeat";
import ObjectID from "../../Types/ObjectID";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import { resolveReferenceId } from "../Utils/Database/ProjectScopedReferenceValidator";
import PushDeviceType from "../../Types/PushNotification/PushDeviceType";
import Phone from "../../Types/Phone";
import SMS from "../../Types/SMS/SMS";
import TelegramMessage from "../../Types/Telegram/TelegramMessage";
import TwilioConfig from "../../Types/CallAndSMS/TwilioConfig";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import WhatsAppMessage from "../../Types/WhatsApp/WhatsAppMessage";
import {
  renderWhatsAppTemplate,
  WhatsAppTemplateIds,
  WhatsAppTemplateLanguage,
  WhatsAppTemplateId,
} from "../../Types/WhatsApp/WhatsAppTemplates";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import UserNotificationExecutionStatus from "../../Types/UserNotification/UserNotificationExecutionStatus";
import UserNotificationStatus from "../../Types/UserNotification/UserNotificationStatus";
import Incident from "../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../Models/DatabaseModels/Monitor";
import Project from "../../Models/DatabaseModels/Project";
import ShortLink from "../../Models/DatabaseModels/ShortLink";
import UserCall from "../../Models/DatabaseModels/UserCall";
import UserEmail from "../../Models/DatabaseModels/UserEmail";
import UserPush from "../../Models/DatabaseModels/UserPush";
import UserSMS from "../../Models/DatabaseModels/UserSMS";
import UserTelegram from "../../Models/DatabaseModels/UserTelegram";
import UserSlack from "../../Models/DatabaseModels/UserSlack";
import UserMicrosoftTeams from "../../Models/DatabaseModels/UserMicrosoftTeams";
import UserMattermost from "../../Models/DatabaseModels/UserMattermost";
import UserWebhook from "../../Models/DatabaseModels/UserWebhook";
import CustomNotificationChannel from "../../Models/DatabaseModels/CustomNotificationChannel";
import User from "../../Models/DatabaseModels/User";
import UserWhatsApp from "../../Models/DatabaseModels/UserWhatsApp";
import Model from "../../Models/DatabaseModels/UserNotificationRule";
import UserOnCallLog from "../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../Models/DatabaseModels/UserOnCallLogTimeline";
import OnCallPageLinks from "../Utils/OnCall/OnCallPageLinks";
import {
  OnCallPageCallInput,
  OnCallPageCallRecord,
  buildOnCallPageCallData,
} from "../../Utils/Call/OnCallPageCall";
import {
  CallMessageVariable,
  callMessageUsesVariable,
  toStoredCallMessageTemplate,
} from "../../Utils/Call/OnCallPageCallMessage";
import {
  getEnglishPageTranslator,
  getOnCallPageAcknowledge,
  getOnCallPageCantTakeItEscalate,
  getOnCallPageChatHeadline,
  getOnCallPageEmailSubject,
  getOnCallPageKindLabel,
  getOnCallPageNoResources,
  getOnCallPageNoRootCause,
  getOnCallPageOnCallWhyLine,
  getOnCallPageRecordLabel,
  getOnCallPageSmsWords,
  getOnCallPageStateName,
  getOnCallPageTapToAcknowledge,
  getOnCallPageUntitledMember,
  getOnCallPageViewInOneUptime,
  OnCallPageKind,
  OnCallPageSmsWords,
} from "../../Types/OnCallDutyPolicy/OnCallPageWords";
import { StateListType } from "../../Utils/StateOrder";
import { DEFAULT_READER_LANGUAGE } from "../../Types/ReaderLanguage";
import { Translator } from "../../Types/Translator";
import { getServerTranslator } from "../Utils/ServerTranslation";
import getCallInLanguage from "../Utils/Call/CallInLanguage";
import UserLanguage from "../Utils/Notification/UserLanguage";
import OnCallRuleClaimsInFlight, {
  OnCallRuleClaimInFlight,
} from "../Utils/OnCall/OnCallRuleClaimsInFlight";
import OnCallSendAttempt from "../Utils/OnCall/OnCallSendAttempt";
import OnCallRunFailure, {
  OnCallRunFailureKind,
} from "../Utils/OnCall/OnCallRunFailure";
import {
  OnCallPageAgainNotice,
  getOnCallAcknowledgementTimeoutInMinutes,
  getOnCallPageAgainEmailLine,
  getOnCallPageAgainHeadline,
  getOnCallPageAgainWhyLine,
  isOnCallPageAgainRun,
} from "../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import {
  OnCallPersonPageNotice,
  getOnCallPersonPageCallSentence,
  getOnCallPersonPageEmailLine,
  getOnCallPersonPageEmailMessageLine,
  getOnCallPersonPageEmailSubject,
  getOnCallPersonPageLead,
  getOnCallPersonPageQuotedMessage,
  getOnCallPersonPageWhyLine,
  isOnCallPersonPage,
  isOnCallPolicyStartedByHandNotice,
} from "../../Types/OnCallDutyPolicy/OnCallPersonPage";
import { isOnCallPolicyStartedByHand } from "../../Types/OnCallDutyPolicy/OnCallPolicyStartedByHand";
import {
  OnCallObserverPageRecordKind,
  getOnCallObserverPageAcknowledgeLabel,
  getOnCallObserverPageEmailSubject,
  getOnCallObserverPageEmailWhy,
  getOnCallObserverPageLead,
  getOnCallObserverPageNotice,
  getOnCallObserverPageSmsAction,
  getOnCallObserverPageSmsLead,
  isOnCallObserverPage,
} from "../../Types/OnCallDutyPolicy/OnCallObserverPage";
import OnCallDutyPolicyExecutionLog from "../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyEscalationRule from "../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicySchedule from "../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "../../Models/DatabaseModels/Team";
import OnCallDutyPolicyScheduleService from "./OnCallDutyPolicyScheduleService";
import Alert from "../../Models/DatabaseModels/Alert";
import AlertService from "./AlertService";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import AlertSeverityService from "./AlertSeverityService";
import AlertEpisode from "../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeService from "./AlertEpisodeService";
import AlertEpisodeMember from "../../Models/DatabaseModels/AlertEpisodeMember";
import AlertEpisodeMemberService from "./AlertEpisodeMemberService";
import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeService from "./IncidentEpisodeService";
import IncidentEpisodeMember from "../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodeMemberService from "./IncidentEpisodeMemberService";
import WorkspaceNotificationRule from "../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "./WorkspaceProjectAuthTokenService";
import PushNotificationService from "./PushNotificationService";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "../../Types/Workspace/WorkspaceType";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadMarkdown,
} from "../../Types/Workspace/WorkspaceMessagePayload";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import ProductBrandingText from "../Utils/ProductBrandingText";
import { ONEUPTIME_PRODUCT_NAME } from "../../Types/Branding/ProductBranding";
import {
  buildOnCallPageSms,
  OnCallPageSmsKind,
  OnCallPageSmsLanguage,
} from "../../Utils/Sms/OnCallPageSms";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import { getOnCallPagePushCategory } from "../../Types/PushNotification/PushNotificationCategory";
import logger, { LogAttributes } from "../Utils/Logger";
import SharedReads from "../Utils/SharedReads";
import Select from "../Types/Database/Select";
import ProjectMembership from "../Utils/TeamMember/ProjectMembership";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { mdText } from "../../Utils/Markdown/FeedMarkdown";
import EpisodeMemberEmailList, {
  ALERT_NUMBER_BADGE,
  EpisodeMemberEmailListItem,
  INCIDENT_NUMBER_BADGE,
} from "../Utils/Mail/EpisodeMemberEmailList";
import OnCallTestPageDelivery from "../Utils/OnCall/OnCallTestPageDelivery";
import { OnCallPageChannel } from "../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  PAGING_METHOD_COLUMNS,
  PagingMethodColumn,
  getChannelForPagingMethodColumn,
} from "../../Types/NotificationRule/PagingLadder";
import {
  PagingLadderDefaultStep,
  getPagingLadderDefaultStepsForChannel,
  readPagingLadderDefault,
} from "../../Types/NotificationRule/PagingLadderDefault";
import {
  getOnCallCustomChannelSendFailedMessage,
  getOnCallSendFailedMessage,
  getOnCallWorkspaceSendFailedMessage,
} from "../../Types/OnCallDutyPolicy/OnCallSendFailureLine";
import { getOnCallTestPageNotVerifiedMessage } from "../../Types/OnCallDutyPolicy/OnCallTestPageLine";
import {
  ON_CALL_PAGE_RECORD_NOT_FOUND_MESSAGE,
  OnCallPageRecordGoneException,
} from "../../Types/OnCallDutyPolicy/OnCallPageRecordGone";

// The record a page to a custom channel is about, with the words its push would carry.
interface CustomChannelPagedRecord {
  title: string;
  message: string;
  project: CustomChannelReference;
  record: CustomChannelRecord;
}

/*
 * One rule a verified method starts with in every card: at once, or at a
 * step of the project's default ladder (#7449), a push one with its sound
 * and repeat.
 */
type DefaultRuleStep = Pick<
  PagingLadderDefaultStep,
  "notifyAfterMinutes" | "pushNotificationLevel" | "repeatEveryMinutes"
>;

export interface NotificationMethodDescriptor {
  userEmailId?: ObjectID;
  userSmsId?: ObjectID;
  userCallId?: ObjectID;
  userWhatsAppId?: ObjectID;
  userTelegramId?: ObjectID;
  userSlackId?: ObjectID;
  userMicrosoftTeamsId?: ObjectID;
  userMattermostId?: ObjectID;
  userPushId?: ObjectID;
  userWebhookId?: ObjectID;
  customNotificationChannelId?: ObjectID;
}

/*
 * Everything a single delivery attempt needs to know about the page it is
 * carrying: which project, which entity fired it, which escalation produced it,
 * and which UserOnCallLog row it must reconcile against. This used to be an
 * inline object literal on executeNotificationRuleItem; it is named here because
 * the fallback path (executeFallbackNotification) hands the very same bundle to
 * the very same delivery code, and because callers outside this file now need to
 * be able to type a variable against it.
 */
export interface ExecuteNotificationRuleOptions {
  projectId: ObjectID;
  triggeredByIncidentId?: ObjectID | undefined;
  triggeredByAlertId?: ObjectID | undefined;
  triggeredByAlertEpisodeId?: ObjectID | undefined;
  triggeredByIncidentEpisodeId?: ObjectID | undefined;
  userNotificationEventType: UserNotificationEventType;
  onCallPolicyExecutionLogId?: ObjectID | undefined;
  onCallPolicyId: ObjectID | undefined;
  onCallPolicyEscalationRuleId?: ObjectID | undefined;
  userNotificationLogId: ObjectID;
  userBelongsToTeamId?: ObjectID | undefined;
  onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
  onCallScheduleId?: ObjectID | undefined;
  /*
   * Which repeat of the rule this is (NotificationRepeat), 1 for the first
   * push sent again; absent for the rule's first push. A repeat is claimed on
   * the on-call log under a key of its own, so it is sent once whatever the
   * first push's claim says.
   */
  repeatNumber?: number | undefined;
}

/*
 * What a person's page is about, and where it sits in its run: everything
 * their log of it (UserOnCallLog) is written with, whether its notification
 * rules run (startUserNotificationRulesExecution) or it is merged into their
 * open page from another policy's run (recordMergedPage).
 */
export interface UserOnCallLogPageOptions {
  projectId: ObjectID;
  triggeredByIncidentId?: ObjectID | undefined;
  triggeredByAlertId?: ObjectID | undefined;
  triggeredByAlertEpisodeId?: ObjectID | undefined;
  triggeredByIncidentEpisodeId?: ObjectID | undefined;
  userNotificationEventType: UserNotificationEventType;
  onCallPolicyExecutionLogId?: ObjectID | undefined;
  onCallPolicyId: ObjectID | undefined;
  onCallPolicyEscalationRuleId?: ObjectID | undefined;
  userBelongsToTeamId?: ObjectID | undefined;
  onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
  onCallScheduleId?: ObjectID | undefined;
  overridedByUserId?: ObjectID | undefined;
}

export interface ExecuteFallbackNotificationOptions
  extends ExecuteNotificationRuleOptions {
  userId: ObjectID;
  userOnCallLogId: ObjectID;
  ruleType: NotificationRuleType;
  // Only used to explain, in prose, which severity had no rule configured.
  severityName: string;
}

/*
 * All the fallback needs to pick what to page a person by: whom, in which
 * project, for which kind of page - whether it then sends to what it picks
 * (executeFallbackNotification) or only says what it would (getFallbackRules,
 * for a test page's preview).
 */
export type FallbackRecipient = Pick<
  ExecuteFallbackNotificationOptions,
  "projectId" | "userId" | "ruleType"
>;

// One method the fallback picked: its channel's name, and an unsaved rule naming it.
export interface FallbackRule {
  channelName: string;
  rule: Model;
}

/*
 * Why the fallback returns an outcome and not just a boolean.
 *
 * Its caller (UserOnCallLogService.onCreateSuccess) has to pick a
 * UserNotificationExecutionStatus out of the answer, and
 * UserNotificationExecutionStatus.Error is TERMINAL — ExecutePendingExecutions
 * selects Executing and TimeoutStuckExecutions selects Started, so nothing
 * anywhere re-selects an Error log. That makes the two ways of not notifying
 * somebody opposites rather than synonyms: "this responder has nothing we can
 * page them on" is a real, permanent misconfiguration worth burning the log
 * for, while "the send raised" is a bad minute that a terminal status would
 * turn into a permanently dropped page. Both are `notified: false`, so the
 * difference has to survive the return or the caller cannot act on it.
 */
export enum FallbackNotificationOutcome {
  /*
   * A page was handed to at least one sender. Nothing below observes what the
   * sender then did with it — every send in deliverNotificationForRule is
   * fire-and-forget — so this means dispatched, not received.
   */
  Delivered = "Delivered",

  /*
   * There was nothing to try. The responder has no verified method the
   * fallback may use and no webhook, or the only paid channels they have are
   * switched off at the project level. Permanent: a retry finds the same
   * nothing, and only a human adding a notification method changes it.
   */
  NoUsableNotificationMethod = "NoUsableNotificationMethod",

  /*
   * There was something to try and none of it went out: a send raised, or a
   * chosen channel had no template for this event type, or another run already
   * holds the fallback claim on this log and owns the outcome. All three are
   * transient from the caller's point of view — none of them is evidence that
   * the responder is unreachable, so none of them justifies a terminal status.
   * The last is told apart by isHeldByAnotherRun: the run holding the claim
   * is sending, and writes the log's outcome itself.
   */
  DeliveryFailed = "DeliveryFailed",

  /*
   * The person paged is not a member of the project - they left, or never
   * accepted their invitation - so nothing is sent on the project's behalf
   * to them, and none of their methods is looked at. Final, and not a
   * configuration problem anybody has to fix: there is nobody to reach.
   */
  NotAProjectMember = "NotAProjectMember",
}

export interface FallbackNotificationResult {
  outcome: FallbackNotificationOutcome;
  /*
   * Mirror of `outcome === FallbackNotificationOutcome.Delivered`, kept because
   * most read sites only want the yes/no and re-deriving the comparison at each
   * one is how a caller ends up asserting the wrong half of the enum.
   */
  notified: boolean;
  channelsUsed: Array<string>;
  /*
   * The fallback failed, for a reason a retry can outlast, before anything
   * of it reached a sender, and its claim was given back: it can be tried
   * again (issue #8469). What it failed with.
   */
  toTryAgainAfter?: unknown;
  /*
   * Another run holds the fallback's claim on this log: it fell back for it
   * at the same moment, and owns what happens next - its send, the log's
   * status, any alert. Nothing was sent by this one, and its caller writes
   * nothing over that run's page (DeliveryFailed).
   */
  isHeldByAnotherRun?: boolean | undefined;
}

/*
 * The fallback is not tied to any UserNotificationRule row — there is no rule,
 * which is the whole reason it runs — so it claims the on-call log under this
 * reserved literal instead of a rule id. `executedNotificationRules` is a jsonb
 * map keyed by arbitrary text, so the literal sits beside real rule uuids and
 * can never collide with one.
 */
export const FALLBACK_NOTIFICATION_CLAIM_KEY: string = "__fallback__";

// What a page's text message is about, as its words in a language name it.
const ON_CALL_PAGE_KIND_OF_SMS_KIND: Readonly<
  Record<OnCallPageSmsKind, OnCallPageKind>
> = {
  [OnCallPageSmsKind.Incident]: OnCallPageKind.Incident,
  [OnCallPageSmsKind.Alert]: OnCallPageKind.Alert,
  [OnCallPageSmsKind.IncidentEpisode]: OnCallPageKind.IncidentEpisode,
  [OnCallPageSmsKind.AlertEpisode]: OnCallPageKind.AlertEpisode,
};

/*
 * ---------------------------------------------------------------------------
 * DELETION IMPACT — "what would I lose by deleting this?", asked BEFORE the
 * delete.
 *
 * Two writes a responder makes about their own configuration can take away the
 * only thing standing between a page and nobody hearing it, and neither one
 * looks like that from the screen it is made on:
 *
 *   - Deleting a RULE can remove the LAST rule covering one
 *     (ruleType x severity) cell. The rule table is a list of rows, not a
 *     coverage grid, so "this is the only thing left for Sev1 incidents" is
 *     visible nowhere at the moment somebody clicks delete.
 *
 *   - Deleting a METHOD CASCADES. Every method foreign key on
 *     UserNotificationRule is onDelete: "CASCADE" — and each method service
 *     deletes the rows in its own onBeforeDelete as well, so the cascade
 *     happens whether or not the database does it — which means removing one
 *     phone number destroys every rule that pointed at it. The delete dialog
 *     for a phone number mentions notification rules nowhere at all. This is
 *     the more dangerous of the two by a distance, because the loss is not even
 *     the thing being deleted.
 *
 * Everything here is ADVISORY and is deliberately shaped as a QUESTION the
 * caller asks first, not as a hook that throws. The deletion still goes through
 * the ordinary CRUD path afterwards and nothing below can stop it, for two
 * reasons. The first is that this is the user's own configuration and they are
 * entitled to it — turning "I do not want to be woken by Sev4 alerts" into
 * something a human needs permission for is a worse product than the accident
 * it prevents. The second is that a throwing hook would break the LEGITIMATE
 * deletes too: a user leaving a project, an admin retiring a decommissioned
 * number, a team cleaning up after a migration. The goal is not that nobody
 * does this. It is that nobody does it by accident.
 *
 * "Is this person on call anywhere" is answered by OnCallReadinessService and
 * is never re-derived here. A second answer to that question that disagreed
 * with the readiness page would be worse than no answer: an admin who is told
 * "you are not on call" by a delete dialog and "NotReachable on 3 policies" by
 * the readiness table has no way to know which one to believe, and will end up
 * believing the reassuring one.
 * ---------------------------------------------------------------------------
 */

/*
 * The channel vocabulary is ReadinessMethodType, re-exported under the name the
 * deletion API uses. Sharing one enum with readiness (which in turn shares its
 * literals with the fallback's `channelsUsed`) means an operator reading
 * "Telegram" in a delete warning, "Telegram" in the readiness table and
 * "notified via fallback (Telegram)" in an execution log is reading the same
 * word about the same thing. It is also what lets a notification-method service
 * name its own channel without importing the readiness module.
 */
export { ReadinessMethodType as NotificationMethodChannel };

/**
 * One (ruleType x severity) cell that has at least one rule now and would have
 * none after the deletion.
 *
 * A cell that merely loses SOME of its rules is not here. That is deliberate
 * and it matches the coverage model readiness renders: a cell with two rules on
 * two different methods is covered, a cell with one rule is covered, and only a
 * cell with zero is a gap. Reporting "you will be paged on one fewer channel"
 * with the same weight as "you will not be paged at all" is how a warning
 * surface trains people to click through it.
 */
export interface CoverageLossCell {
  ruleType: NotificationRuleType;
  /**
   * Undefined only for the two handoff rule types, which carry no severity.
   * Those are reported separately (handoffNotificationsLost), so in practice
   * every cell in `coverageLost` has one.
   */
  severityId?: ObjectID | undefined;
  severityName?: string | undefined;
  /** How many rules this deletion takes out of this cell. Always >= 1. */
  rulesRemoved: number;
}

/**
 * Whether anything will still be able to page this user once the deletion has
 * happened.
 *
 * Four values rather than a boolean because two of the four are things this
 * preview knows FOR CERTAIN and two are not, and collapsing them would mean
 * either inventing a false green or crying wolf at everybody.
 *
 * The certainty comes from one structural fact: a method must be verified to be
 * used at all, and of the seven channels, Push, Email and Webhook have no
 * project switch that can turn them off (see OnCallReadinessService.
 * isChannelEnabled — the first two are zero-cost and the third is somebody
 * else's endpoint). So "no verified method survives" is definitely unreachable,
 * and "a verified Push/Email/Webhook survives" is definitely reachable. What is
 * left over — a user whose surviving methods are all on the four paid channels
 * — depends on project settings this preview does not read, and says so.
 *
 * A survivor that readiness marks isUndelivered — an SMS or WhatsApp number,
 * or an email address, whose last pages were not delivered (#12946, #13086)
 * — reaches nobody, as readiness counts it (#13085): with only such methods
 * left, the user is unreachable too, though verified methods survive.
 */
export enum PostDeletionReachability {
  /** A verified method on a channel no project setting can disable survives. */
  Reachable = "Reachable",

  /**
   * Verified methods survive, but every one of them is on a paid channel
   * (SMS, Call, WhatsApp, Telegram) that the project can switch off. Whether
   * this user can still be paged is a project setting, and the readiness page
   * is the surface that knows.
   */
  DependsOnProjectSettings = "DependsOnProjectSettings",

  /**
   * Nothing verified survives, or nothing but methods whose last pages were not
   * delivered (#13085). This deletion is the one that takes away the last way
   * of reaching this person — no rule, and no fallback either, since the
   * fallback needs a verified method too, and can only page such a method.
   */
  NotReachable = "NotReachable",

  /**
   * They could not be paged before this deletion either. Worth its own value
   * rather than being folded into NotReachable: the sentence an admin needs is
   * "this was already broken", not "you are about to break it".
   */
  AlreadyNotReachable = "AlreadyNotReachable",

  /**
   * Readiness had no answer — the user is not a member of this project, or has
   * no User row. Never guessed at, because a guess here is exactly the false
   * green this whole feature exists to prevent.
   */
  Unknown = "Unknown",
}

export interface NotificationDeletionImpact {
  projectId: ObjectID;
  userId: ObjectID;

  /**
   * Whether this user is reachable by ANY on-call policy in the project, and by
   * which doors. Straight from OnCallReadinessService, never re-derived.
   */
  isOnCallResponder: boolean;
  reachedVia: Array<ResponderSource>;

  /** How many UserNotificationRule rows this deletion would remove in total. */
  rulesDeletedCount: number;

  coverageLost: Array<CoverageLossCell>;

  /**
   * The shift-change notifications ("you are now on call") that would stop.
   * Kept apart from coverageLost because nobody is waiting on one of these and
   * mixing them in would put a missed Sev1 page and a missed courtesy note in
   * the same list at the same weight.
   */
  handoffNotificationsLost: Array<NotificationRuleType>;

  reachability: PostDeletionReachability;

  /**
   * Verified methods that would remain. Zero makes NotReachable true, and so
   * does every one of them being a method whose last pages were not
   * delivered (#13085): NotReachable with a count above zero says that.
   */
  verifiedMethodCountAfterDeletion: number;

  /**
   * Whether a page with no matching rule still falls back to this user's
   * verified methods. It decides whether losing a cell means "the page arrives
   * on the wrong channel" or "the page is dropped", which is the difference
   * between an annoyance and an outage.
   */
  isFallbackEnabled: boolean;

  /**
   * TRUE means this answer is INCOMPLETE — the read of this user's rules hit
   * its page ceiling. Reported rather than swallowed because the two directions
   * it can be wrong in are not symmetric: unread rules that would have SURVIVED
   * make this over-warn (harmless), unread rules that would have been DELETED
   * make it under-warn, which is the failure mode that matters.
   */
  isTruncated: boolean;

  /**
   * Sentences to show the human, most consequential first. Each one names a
   * specific thing that is lost and what happens because of it — the same
   * contract as OnCallReadinessService's `reasons`, because these two surfaces
   * are read by the same person about the same configuration and must not
   * sound like two different products.
   */
  warnings: Array<string>;
}

/** The notification method row a deletion preview is about, once resolved. */
interface DeletedNotificationMethod {
  methodType: ReadinessMethodType;
  /**
   * The id of the row being deleted: which of the user's readiness methods
   * goes, when they have two of one channel (#13085).
   */
  methodId: ObjectID;
  userId: ObjectID;
  /**
   * Whether the row being deleted was itself usable. An unverified method is
   * never used by anything unless it is an admin-added SMS or call number
   * paged before verification under the server policy, so deleting an unusable
   * unverified row cannot change reachability — and counting it as a loss
   * would put a scary sentence in front of somebody cleaning up a typo'd phone
   * number they never confirmed.
   */
  isVerified: boolean;
  isUsableUnverified?: boolean | undefined;
}

/** One (ruleType x severity) cell while the before/after picture is built. */
interface DeletionCellState {
  ruleType: NotificationRuleType;
  severityKind: SeverityKind;
  severityId: string;
  rulesBefore: number;
  rulesRemoved: number;
  /**
   * Whether an opt-out row for this cell SURVIVES the deletion. A surviving
   * opt-out means the silence is deliberate and losing the last rule is not a
   * gap; an opt-out that is itself being deleted must not suppress the warning,
   * because after the write there is neither a rule nor a stated intention.
   */
  hasOptOut: boolean;
}

/** The same before/after picture for a rule type that carries no severity. */
interface DeletionHandoffState {
  rulesBefore: number;
  rulesRemoved: number;
  hasOptOut: boolean;
}

/** A severity's display name and its position in the project's own ordering. */
interface DeletionSeverityRef {
  name: string;
  rank: number;
}

enum SeverityKind {
  Incident = "Incident",
  Alert = "Alert",
}

interface PagingRuleTypeScope {
  ruleType: NotificationRuleType;
  severityKind: SeverityKind;
  severityColumn: "incidentSeverityId" | "alertSeverityId";
  /** Plural noun for the warning sentence: "no rule covers Sev1 incidents". */
  subjectNoun: string;
}

/*
 * Which severity column scopes which rule type. This is the same table
 * OnCallReadinessService keeps as RULE_TYPE_SCOPES and it has to stay in
 * agreement with it: an alert rule matched against an incident severity id
 * matches nothing at runtime, so a preview that paired them would report a cell
 * as covered by a rule that can never fire — the exact shape of Gap G, where
 * episode rules were written with a NULL severity and were unreachable and
 * invisible at the same time. The severity is always taken from the column the
 * RULE TYPE dictates, never from whichever one happens to be populated.
 */
const PAGING_RULE_TYPE_SCOPES: Array<PagingRuleTypeScope> = [
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    severityKind: SeverityKind.Incident,
    severityColumn: "incidentSeverityId",
    subjectNoun: "incidents",
  },
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
    severityKind: SeverityKind.Incident,
    severityColumn: "incidentSeverityId",
    subjectNoun: "incident episodes",
  },
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
    severityKind: SeverityKind.Alert,
    severityColumn: "alertSeverityId",
    subjectNoun: "alerts",
  },
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    severityKind: SeverityKind.Alert,
    severityColumn: "alertSeverityId",
    subjectNoun: "alert episodes",
  },
];

/*
 * The two rule types that are about the user's shift rather than about anything
 * that fired. They carry no severity, so they are one cell each.
 */
const HANDOFF_RULE_TYPES: Array<NotificationRuleType> = [
  NotificationRuleType.WHEN_USER_GOES_ON_CALL,
  NotificationRuleType.WHEN_USER_GOES_OFF_CALL,
];

type ChannelListFunction = () => Array<string>;

/**
 * The channels no project setting can switch off. Push and Email are
 * zero-cost, Webhook is somebody else's endpoint, a Custom Channel is the
 * installation admin's own service, and Slack / Microsoft Teams / Mattermost
 * ride on the project's own workspace connection at no per-message cost, so
 * nothing gates them — which is what makes "a verified one of these survives"
 * a CERTAIN answer to "can this person still be paged" rather than a hopeful
 * one. Kept in step with OnCallReadinessService.isChannelEnabled, which
 * returns true for exactly these seven unconditionally.
 *
 * A FUNCTION rather than a module-level constant, and that is load-bearing
 * rather than stylistic: this module and OnCallReadinessService import each
 * other, so whichever one is loaded second sees the other's exports still
 * empty. Reading ReadinessMethodType while this module is being evaluated
 * therefore throws on ONE of the two load orders and not the other — a crash
 * that depends on which file some unrelated caller happened to import first,
 * which is about the worst possible failure to debug. Read on call, both orders
 * are long since settled. The same rule applies to every enum below that comes
 * from OnCallReadinessService.
 */
const channelsWithNoProjectSwitch: ChannelListFunction = (): Array<string> => {
  return [
    ReadinessMethodType.Push,
    ReadinessMethodType.Email,
    ReadinessMethodType.Slack,
    ReadinessMethodType.MicrosoftTeams,
    ReadinessMethodType.Mattermost,
    ReadinessMethodType.Webhook,
    ReadinessMethodType.CustomChannel,
  ];
};

type ResponderSourceProseFunction = (source: ResponderSource) => string;

/**
 * How each responder source reads in a sentence. The enum values are single
 * words chosen for a chip; a warning has room to say what they mean, and
 * "Override" on its own tells a user nothing about why they are on call.
 *
 * The map is built inside the call for the module-evaluation reason above —
 * a computed key is read at definition time, so a module-level Record would
 * carry exactly the same load-order crash. Typed as a full Record so that a new
 * ResponderSource fails to compile here rather than rendering as a blank.
 */
const responderSourceProse: ResponderSourceProseFunction = (
  source: ResponderSource,
): string => {
  const prose: Record<ResponderSource, string> = {
    [ResponderSource.Direct]: "directly on an escalation rule",
    [ResponderSource.Team]: "through a team",
    [ResponderSource.Schedule]: "through a schedule",
    [ResponderSource.Override]: "through an override",
  };

  return prose[source];
};

/*
 * Rows per page for the rule read, and a ceiling on how many pages one preview
 * may take. LIMIT_PER_PROJECT is the largest read the database layer will
 * serve, so it is the biggest page that survives a round trip. One user's rules
 * are bounded by (rule types x severities x methods) and land far below one
 * page in any real project; the loop exists so that the one project where that
 * is not true gets a truthful answer instead of a silently truncated one.
 */
const DELETION_IMPACT_PAGE_SIZE: number = LIMIT_PER_PROJECT;
const MAX_DELETION_IMPACT_PAGES: number = 50;

/*
 * Why the person a page reached cannot be added to the channels of the
 * record it was for (runWorkspaceRulesForOnCallNotification): the page named
 * no record, or more than one.
 */
export const ON_CALL_INVITE_RECORD_MISSING_MESSAGE: string =
  "An incident, an alert or an episode is required.";
export const ON_CALL_INVITE_RECORDS_MIXED_MESSAGE: string =
  "A page is for one record: an incident, an alert or an episode.";

/*
 * What a page's messages read of the incident it is about
 * (readIncidentOfAPage), and the severity its person's rules are picked by.
 */
const INCIDENT_OF_A_PAGE_SELECT: Select<Incident> = {
  _id: true,
  title: true,
  description: true,
  projectId: true,
  project: {
    name: true,
    // The project's own call message (#12547), said by its calls.
    callMessageTemplate: true,
  },
  currentIncidentState: {
    name: true,
    color: true,
  },
  incidentSeverityId: true,
  incidentSeverity: {
    name: true,
    color: true,
  },
  rootCause: true,
  incidentNumber: true,
  incidentNumberWithPrefix: true,
  /*
   * No relations here: AcknowledgeIncident.hbs's Resources Affected row is
   * built from every resource the incident is linked to, which
   * generateEmailTemplateForIncidentCreated reads itself.
   */
};

const ALERT_OF_A_PAGE_SELECT: Select<Alert> = {
  _id: true,
  title: true,
  description: true,
  projectId: true,
  project: {
    name: true,
    // The project's own call message (#12547), said by its calls.
    callMessageTemplate: true,
  },
  currentAlertState: {
    name: true,
    color: true,
  },
  alertSeverityId: true,
  alertSeverity: {
    name: true,
    color: true,
  },
  alertNumber: true,
  alertNumberWithPrefix: true,
  /*
   * AcknowledgeAlert.hbs has always asked for a Root Cause row, but this
   * select never loaded the column and the template's `{{#if text}}` guard
   * silently dropped the row — so the one person being woken up for the
   * alert was the only one who could not see why it fired. The other three
   * on-call templates already select it.
   */
  rootCause: true,
  /*
   * The series a grouped monitor raised this alert for (the pod or
   * container), which the Resources Affected row names in place of the
   * monitor - as the alert owner emails do. The linked resources themselves
   * are read by generateEmailTemplateForAlertCreated.
   */
  seriesLabels: true,
};

const ALERT_EPISODE_OF_A_PAGE_SELECT: Select<AlertEpisode> = {
  _id: true,
  title: true,
  description: true,
  projectId: true,
  project: {
    name: true,
    // The project's own call message (#12547), said by its calls.
    callMessageTemplate: true,
  },
  currentAlertState: {
    name: true,
    color: true,
  },
  alertSeverityId: true,
  alertSeverity: {
    name: true,
    color: true,
  },
  episodeNumber: true,
  episodeNumberWithPrefix: true,
  rootCause: true,
};

const INCIDENT_EPISODE_OF_A_PAGE_SELECT: Select<IncidentEpisode> = {
  _id: true,
  title: true,
  description: true,
  projectId: true,
  project: {
    name: true,
    // The project's own call message (#12547), said by its calls.
    callMessageTemplate: true,
  },
  currentIncidentState: {
    name: true,
    color: true,
  },
  incidentSeverityId: true,
  incidentSeverity: {
    name: true,
    color: true,
  },
  episodeNumber: true,
  episodeNumberWithPrefix: true,
  rootCause: true,
};

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  public async executeNotificationRuleItem(
    userNotificationRuleId: ObjectID,
    options: ExecuteNotificationRuleOptions,
  ): Promise<void> {
    /*
     * Atomically claim this rule for this on-call log BEFORE sending, so two
     * overlapping cron runs cannot both mark the rule un-executed and both
     * notify — double-paging the responder for one escalation (audit F7). The
     * previous read-check-then-blind-save was a non-atomic TOCTOU. If the claim
     * was already taken (or the log is gone), skip.
     *
     * A send that fails before anything of it reached a sender
     * (OnCallSendAttempt) - a database error reading the rule, the
     * incident, the project's Twilio settings, or writing the
     * notification's row - gives its claim back, so the next tick sends the
     * rule once. It used to keep it, and the rule - "call me after 10
     * minutes" - was never sent at all (issue #8407). One that reached a
     * sender keeps it: sending it again would page twice.
     *
     * The claim is kept in flight (OnCallRuleClaimsInFlight) from just
     * before it is taken until its page is handed over or the claim is
     * given back, so one whose give-back fails, or whose process stops
     * before the send, is settled by the person's-log worker at the log's
     * next try.
     */
    const claim: OnCallRuleClaimInFlight = {
      claimKey: UserOnCallLogService.getNotificationRuleClaimKey({
        userNotificationRuleId: userNotificationRuleId,
        repeatNumber: options.repeatNumber,
      }),
      ruleId: userNotificationRuleId.toString(),
      claimedAt: OneUptimeDate.getCurrentDate(),
      owed: false,
    };

    await OnCallRuleClaimsInFlight.keep(options.userNotificationLogId, claim);

    const claimedRuleExecution: boolean =
      await UserOnCallLogService.claimNotificationRuleExecution({
        userOnCallLogId: options.userNotificationLogId,
        userNotificationRuleId: userNotificationRuleId,
        repeatNumber: options.repeatNumber,
        claimedAt: claim.claimedAt,
      });

    if (!claimedRuleExecution) {
      // already executed by this or a concurrent run.
      await OnCallRuleClaimsInFlight.forget(options.userNotificationLogId);
      return;
    }

    const attempt: OnCallSendAttempt = OnCallSendAttempt.begin();

    try {
      await attempt.run((): Promise<void> => {
        return this.sendClaimedNotificationRule(
          userNotificationRuleId,
          options,
        );
      });
    } catch (err) {
      /*
       * A record found gone, or data a retry cannot fix, ends the person's
       * log (UserOnCallLog:ExecutePendingExecutions): there is no next try
       * to send the rule on, and its claim stays.
       */
      const isTriedAgain: boolean =
        !(err instanceof OnCallPageRecordGoneException) &&
        OnCallRunFailure.classify(err) !== OnCallRunFailureKind.Permanent;

      if (attempt.handedToASender || !isTriedAgain) {
        await OnCallRuleClaimsInFlight.forget(options.userNotificationLogId);
      } else {
        await this.giveBackNotificationRuleClaim({
          claim: claim,
          logId: options.userNotificationLogId,
        });
      }

      throw err;
    }

    await OnCallRuleClaimsInFlight.forget(options.userNotificationLogId);
  }

  /*
   * A claimed rule's send failed before anything of it reached a sender
   * (executeNotificationRuleItem): its claim is given back, and the next
   * tick sends it. Kept in flight as owed first, so a give-back that fails
   * too - the database is often still failing - is made by the worker at
   * the log's next try. Never throws.
   */
  private async giveBackNotificationRuleClaim(data: {
    claim: OnCallRuleClaimInFlight;
    // The person's log the claim is on.
    logId: ObjectID;
  }): Promise<void> {
    const logId: ObjectID = data.logId;

    await OnCallRuleClaimsInFlight.keep(logId, { ...data.claim, owed: true });

    try {
      await UserOnCallLogService.releaseNotificationRuleClaim({
        userOnCallLogId: logId,
        claimKey: data.claim.claimKey,
        claimedAt: data.claim.claimedAt,
      });
    } catch (err) {
      logger.error(
        `Notification rule ${data.claim.ruleId} sent nothing for on-call log ${logId.toString()}, and its claim could not be given back; the person's-log worker gives it back at the log's next try.`,
      );
      logger.error(err);
      return;
    }

    await OnCallRuleClaimsInFlight.forget(logId);

    logger.warn(
      `Notification rule ${data.claim.ruleId} failed before it reached a sender for on-call log ${logId.toString()}; its claim is given back, and it is sent on the log's next try.`,
    );
  }

  /*
   * A rule this call claimed, sent: read with its methods, checked, and
   * handed to the delivery half (executeNotificationRuleItem).
   */
  private async sendClaimedNotificationRule(
    userNotificationRuleId: ObjectID,
    options: ExecuteNotificationRuleOptions,
  ): Promise<void> {
    // find notification rule item.
    const notificationRuleItem: Model | null = await this.findOneById({
      id: userNotificationRuleId!,
      select: {
        _id: true,
        userId: true,
        /*
         * Whether this rule's push may ring through silent mode, the rule's
         * half of the decision the device's isCriticalAlertEnabled below is
         * the other half of. Unselected it would read as the default,
         * Critical, so a rule set to Standard would keep ringing through - the
         * responder told it not to, and it is selected here so it obeys.
         */
        pushNotificationLevel: true,
        /*
         * Every method relation also selects its OWN userId, which none of the
         * channel blocks below read. It is here for the ownership check that
         * runs before delivery: the address a page is sent to comes from these
         * relations, while whose page it is comes from the rule's userId, and
         * nothing in the ORM ever compares the two. See
         * getNotificationMethodsNotOwnedByRuleOwner.
         */
        userCall: {
          phone: true,
          isVerified: true,
          isAddedByAdmin: true,
          userId: true,
        },
        userSms: {
          phone: true,
          isVerified: true,
          isAddedByAdmin: true,
          userId: true,
        },
        userWhatsApp: {
          phone: true,
          isVerified: true,
          userId: true,
        },
        userTelegram: {
          telegramChatId: true,
          telegramUserHandle: true,
          isVerified: true,
          userId: true,
        },
        userSlack: {
          slackUserId: true,
          slackUserName: true,
          isVerified: true,
          userId: true,
        },
        userMicrosoftTeams: {
          microsoftTeamsUserId: true,
          microsoftTeamsUserName: true,
          isVerified: true,
          userId: true,
        },
        userMattermost: {
          mattermostUserId: true,
          mattermostUserName: true,
          isVerified: true,
          userId: true,
        },
        userWebhook: {
          webhookUrl: true,
          name: true,
          secret: true,
          userId: true,
        },
        /*
         * Its name and whether it is on, and nothing else: a channel has no
         * owner to check, and its URL and secret are read by the Enterprise
         * Edition's sender (ee/Server/CustomNotificationChannels) and
         * nowhere else.
         */
        customNotificationChannel: {
          name: true,
          isEnabled: true,
        },
        userEmail: {
          email: true,
          isVerified: true,
          userId: true,
        },
        userPush: {
          deviceToken: true,
          deviceType: true,
          isVerified: true,
          userId: true,
          /*
           * Whether this handset asked to be rung through silent mode. Unselected
           * it reads as undefined, which Boolean()s to false further down - the
           * page still goes out, just quietly, which is the wrong outcome for the
           * one channel a sleeping responder relies on. It is selected here so
           * that cannot happen.
           */
          isCriticalAlertEnabled: true,
          /*
           * The alarm and volume the handset chose. Unselected they read as
           * the defaults, so the page would play the system sound at full
           * volume instead of the one its owner picked.
           */
          criticalAlertSound: true,
          criticalAlertVolume: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * The rule was deleted after the page read it - its owner removed "SMS
     * after 5 minutes" while they were being paged. There is nothing to
     * send for it, and its claim stays taken, so no later tick tries it
     * again; the next tick's read of the person's rules no longer finds it.
     * It used to throw a BadDataException, which ends the person's whole
     * log in Error (UserOnCallLog:ExecutePendingExecutions): every rule of
     * theirs still due - the call after 10 minutes - was never run (issue
     * #8168). Skipping it lets the others run.
     */
    if (!notificationRuleItem) {
      logger.info(
        `Notification rule ${userNotificationRuleId.toString()} was deleted before it was sent for on-call log ${options.userNotificationLogId.toString()}; skipped, and the person's other rules still run.`,
        {
          projectId: options.projectId?.toString(),
          userNotificationRuleId: userNotificationRuleId.toString(),
        } as LogAttributes,
      );

      return;
    }

    /*
     * The last line of defence, and the only one that survives every write path
     * — including ones that do not exist yet.
     *
     * The write-side guards in UserNotificationRuleAdminService stop a rule
     * whose ownership column and method relation name different people from
     * being SAVED. This stops one that somehow exists from being ACTED ON: a
     * row written before those guards landed, one written by internal code
     * running as root, or one written through a path a future change forgets to
     * route through them. Without it, a single bad row silently redirects a
     * responder's pages for as long as nobody thinks to compare two columns
     * that no screen shows side by side.
     */
    const mismatchedChannels: Array<string> =
      this.getNotificationMethodsNotOwnedByRuleOwner(notificationRuleItem);

    if (mismatchedChannels.length > 0) {
      await this.recordMismatchedNotificationMethod(
        notificationRuleItem,
        options,
        mismatchedChannels,
      );

      return;
    }

    if (options.repeatNumber && options.repeatNumber > 0) {
      this.keepOnlyPushMethod(notificationRuleItem);
    }

    /*
     * One pass that shares its reads (SharedReads): what the delivery's
     * messages say alike - the run, the record, the project's Twilio
     * settings - is read once for it, and once for everybody a level pages
     * when it is one of theirs: the level's pass is this one (#12333).
     */
    await SharedReads.share((): Promise<boolean> => {
      return this.deliverNotificationForRule(notificationRuleItem, options);
    });
  }

  /*
   * A repeat sends the rule's push again - and only its push. Repeating is
   * offered on push rules, and the write guards refuse it on a rule without a
   * push device, but a rule written through the API can carry an email, a
   * text or a call beside its phone. Those went out once, with the first
   * push: a repeat never calls a phone line or sends another message, whatever
   * else the rule names. The rule was read for this delivery alone, so it is
   * changed in place.
   */
  private keepOnlyPushMethod(notificationRuleItem: Model): void {
    const rule: Record<string, unknown> =
      notificationRuleItem as unknown as Record<string, unknown>;

    for (const idColumn of UserNotificationRuleAdminService.getNotificationMethodIdColumns()) {
      if (idColumn === "userPushId") {
        continue;
      }

      rule[idColumn] = undefined;
      // The relation beside it: the id column's name without "Id".
      rule[idColumn.replace(/Id$/, "")] = undefined;
    }
  }

  /*
   * Which of a rule's method relations are owned by somebody other than the
   * rule itself.
   *
   * Only a method whose userId was actually LOADED and actually DISAGREES is
   * reported. An unselected column arrives as `undefined`, and reading absence
   * as disagreement would turn this guard into a page-dropping machine on every
   * caller that does not select userId — precisely the failure this whole epic
   * exists to eliminate. Silence here means "no evidence of a mismatch", which
   * is the only safe default for a check that can suppress a page.
   */
  private getNotificationMethodsNotOwnedByRuleOwner(
    notificationRuleItem: Model,
  ): Array<string> {
    const ruleOwnerUserId: ObjectID | undefined = notificationRuleItem.userId;

    if (!ruleOwnerUserId) {
      /*
       * An unowned rule cannot be paged for anybody in the first place — the
       * caller found it by id, not by owner — so there is no owner to compare
       * against and nothing to report.
       */
      return [];
    }

    const methodOwners: Array<{
      label: string;
      ownerUserId: ObjectID | undefined;
    }> = [
      { label: "Email", ownerUserId: notificationRuleItem.userEmail?.userId },
      { label: "SMS", ownerUserId: notificationRuleItem.userSms?.userId },
      { label: "Call", ownerUserId: notificationRuleItem.userCall?.userId },
      {
        label: "WhatsApp",
        ownerUserId: notificationRuleItem.userWhatsApp?.userId,
      },
      {
        label: "Telegram",
        ownerUserId: notificationRuleItem.userTelegram?.userId,
      },
      {
        label: "Slack",
        ownerUserId: notificationRuleItem.userSlack?.userId,
      },
      {
        label: "Microsoft Teams",
        ownerUserId: notificationRuleItem.userMicrosoftTeams?.userId,
      },
      {
        label: "Mattermost",
        ownerUserId: notificationRuleItem.userMattermost?.userId,
      },
      { label: "Push", ownerUserId: notificationRuleItem.userPush?.userId },
      {
        label: "Webhook",
        ownerUserId: notificationRuleItem.userWebhook?.userId,
      },
    ];

    const mismatched: Array<string> = [];

    for (const methodOwner of methodOwners) {
      if (
        methodOwner.ownerUserId &&
        methodOwner.ownerUserId.toString() !== ruleOwnerUserId.toString()
      ) {
        mismatched.push(methodOwner.label);
      }
    }

    return mismatched;
  }

  /*
   * Refuse the whole rule, not merely the offending channel.
   *
   * A rule with a foreign method on it is not a rule with one bad field; it is
   * a row somebody wrote to redirect a page, and delivering its other channels
   * would let the row keep working well enough to escape notice. The timeline
   * row is the point: it is the surface a responder and an operator both read,
   * and it names the channel so the mismatch can be found and repaired rather
   * than merely felt as a page that never arrived.
   */
  private async recordMismatchedNotificationMethod(
    notificationRuleItem: Model,
    options: ExecuteNotificationRuleOptions,
    mismatchedChannels: Array<string>,
  ): Promise<void> {
    logger.error(
      `Notification rule ${notificationRuleItem.id?.toString()} was not executed: its ${mismatchedChannels.join(
        ", ",
      )} notification method does not belong to the user the rule belongs to (${notificationRuleItem.userId?.toString()}).`,
    );

    const logTimelineItem: UserOnCallLogTimeline = this.buildLogTimelineItem(
      notificationRuleItem,
      options,
    );

    logTimelineItem.status = UserNotificationStatus.Error;
    logTimelineItem.statusMessage = `Notification not sent because the ${mismatchedChannels.join(
      ", ",
    )} notification method on this rule belongs to a different user. Please review this notification rule.`;

    await UserOnCallLogTimelineService.create({
      data: logTimelineItem,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Build the timeline row every channel block stamps its status onto.
   *
   * Callers keep ONE instance and mutate it, because after the first create()
   * the instance carries an _id and a second create() with it UPDATEs the row
   * it already wrote instead of inserting a new one. Anything that needs a row
   * genuinely independent of the delivery attempts (the fell-through guard
   * below) must therefore call this again for a fresh instance rather than
   * reuse the one the channel blocks have been writing to.
   */
  private buildLogTimelineItem(
    notificationRuleItem: Model,
    options: ExecuteNotificationRuleOptions,
  ): UserOnCallLogTimeline {
    const logTimelineItem: UserOnCallLogTimeline = new UserOnCallLogTimeline();
    logTimelineItem.projectId = options.projectId;
    logTimelineItem.userNotificationLogId = options.userNotificationLogId;
    logTimelineItem.userId = notificationRuleItem.userId!;
    logTimelineItem.userNotificationEventType =
      options.userNotificationEventType;

    /*
     * The fallback delivers through rules it builds in memory and never saves,
     * so there is not always a rule id to point the row at.
     */
    if (notificationRuleItem.id) {
      logTimelineItem.userNotificationRuleId = notificationRuleItem.id;
    }

    if (options.userBelongsToTeamId) {
      logTimelineItem.userBelongsToTeamId = options.userBelongsToTeamId;
    }

    if (options.onCallPolicyId) {
      logTimelineItem.onCallDutyPolicyId = options.onCallPolicyId;
    }

    if (options.onCallPolicyEscalationRuleId) {
      logTimelineItem.onCallDutyPolicyEscalationRuleId =
        options.onCallPolicyEscalationRuleId;
    }

    if (options.onCallPolicyExecutionLogId) {
      logTimelineItem.onCallDutyPolicyExecutionLogId =
        options.onCallPolicyExecutionLogId;
    }

    if (options.triggeredByIncidentId) {
      logTimelineItem.triggeredByIncidentId = options.triggeredByIncidentId;
    }

    if (options.triggeredByAlertId) {
      logTimelineItem.triggeredByAlertId = options.triggeredByAlertId;
    }

    if (options.triggeredByAlertEpisodeId) {
      logTimelineItem.triggeredByAlertEpisodeId =
        options.triggeredByAlertEpisodeId;
    }

    if (options.triggeredByIncidentEpisodeId) {
      logTimelineItem.triggeredByIncidentEpisodeId =
        options.triggeredByIncidentEpisodeId;
    }

    if (options.onCallDutyPolicyExecutionLogTimelineId) {
      logTimelineItem.onCallDutyPolicyExecutionLogTimelineId =
        options.onCallDutyPolicyExecutionLogTimelineId;
    }

    return logTimelineItem;
  }

  /*
   * The kind of record a page names for its event type - "incident" for an
   * IncidentCreated page that names an incident, and so on - or null when it
   * names none of that kind. deliverNotificationForRule reads only that one.
   */
  private getRecordKindNamedForEventType(
    options: ExecuteNotificationRuleOptions,
  ): string | null {
    switch (options.userNotificationEventType) {
      case UserNotificationEventType.IncidentCreated:
        return options.triggeredByIncidentId ? "incident" : null;
      case UserNotificationEventType.AlertCreated:
        return options.triggeredByAlertId ? "alert" : null;
      case UserNotificationEventType.AlertEpisodeCreated:
        return options.triggeredByAlertEpisodeId ? "alert episode" : null;
      case UserNotificationEventType.IncidentEpisodeCreated:
        return options.triggeredByIncidentEpisodeId ? "incident episode" : null;
      default:
        return null;
    }
  }

  /*
   * The delivery half of executeNotificationRuleItem: given a rule that is
   * already loaded with its method relations, decide what to send on which
   * channel and hand it to the senders.
   *
   * It is split out from the public method so executeFallbackNotification can
   * reuse it with a rule it assembled in memory and never persisted. The claim
   * and the rule lookup that the public method does first are meaningless for a
   * rule that does not exist in the database; everything from here down is
   * exactly what the fallback needs.
   *
   * Returns whether a page was actually handed to a sender, which the fallback
   * needs and the normal path ignores. Resolving without throwing is NOT the
   * same as having sent something: a rule whose channel has no block for this
   * event type falls all the way through to the guard at the bottom, writes an
   * Error row and sends nothing. A caller that read "did not throw" as "paged"
   * would name a channel the responder never heard from.
   */
  private async deliverNotificationForRule(
    notificationRuleItem: Model,
    options: ExecuteNotificationRuleOptions,
  ): Promise<boolean> {
    /*
     * Whether this server pages numbers administrators added before they
     * are verified (#11265). A read that fails is a no.
     */
    let allowUnverifiedAdminPhoneNotifications: boolean = false;

    try {
      allowUnverifiedAdminPhoneNotifications =
        await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications();
    } catch (err) {
      logger.error(err);
    }

    /*
     * A test page (OnCallTestPage) is about no record: every method of the
     * rule gets the test's own message - TEST first, in the person's
     * language - through the same senders, each a row of the person's
     * timeline as for any page (OnCallTestPageDelivery). Its SMS and calls
     * go to the numbers a real page's would, the policy above included
     * (#12627).
     */
    if (
      options.userNotificationEventType === UserNotificationEventType.TestPage
    ) {
      return await OnCallTestPageDelivery.deliver({
        rule: notificationRuleItem,
        options: options,
        translator: getServerTranslator(
          await UserLanguage.getLanguage(notificationRuleItem.userId),
        ),
        newTimelineRow: (): UserOnCallLogTimeline => {
          return this.buildLogTimelineItem(notificationRuleItem, options);
        },
        allowUnverifiedAdminPhoneNotifications:
          allowUnverifiedAdminPhoneNotifications,
      });
    }

    /*
     * The project's default Twilio config for SMS, and its default for
     * calls - one config, when it is the default for both - for the
     * team-member SMS and calls of this rule (Types/CallAndSMS/
     * TwilioConfigDefaults). Without one, the notification service sends
     * through the global config.
     *
     * Read only for a rule that texts or calls - an email, a push or a chat
     * message never uses it - and once for a pass (#12333).
     */
    const projectTwilioConfigForSms: TwilioConfig | undefined =
      notificationRuleItem.userSms?.phone
        ? await this.readProjectTwilioConfigForSms(options.projectId)
        : undefined;

    const projectTwilioConfigForCalls: TwilioConfig | undefined =
      notificationRuleItem.userCall?.phone
        ? await this.readProjectTwilioConfigForCalls(options.projectId)
        : undefined;

    const logTimelineItem: UserOnCallLogTimeline = this.buildLogTimelineItem(
      notificationRuleItem,
      options,
    );

    /*
     * Which channels this rule could actually deliver on, and whether any block
     * below matched the event type. If a channel is contactable but no branch
     * claimed the event, the page vanishes without a trace — the guard at the
     * end of this method turns that into a visible Error row.
     */
    const isSmsUsable: boolean = isPhoneNotificationMethodUsableForDelivery({
      isVerified: notificationRuleItem.userSms?.isVerified,
      isAddedByAdmin: notificationRuleItem.userSms?.isAddedByAdmin,
      allowUnverifiedAdminPhoneNotifications:
        allowUnverifiedAdminPhoneNotifications,
    });
    const isCallUsable: boolean = isPhoneNotificationMethodUsableForDelivery({
      isVerified: notificationRuleItem.userCall?.isVerified,
      isAddedByAdmin: notificationRuleItem.userCall?.isAddedByAdmin,
      allowUnverifiedAdminPhoneNotifications:
        allowUnverifiedAdminPhoneNotifications,
    });

    const contactableChannels: Array<string> = this.getContactableChannelNames(
      notificationRuleItem,
      allowUnverifiedAdminPhoneNotifications,
    );
    let deliveryAttempted: boolean = false;

    // add status and status message and save.

    let incident: Incident | null = null;
    let alert: Alert | null = null;
    let alertEpisode: AlertEpisode | null = null;

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.IncidentCreated &&
      options.triggeredByIncidentId
    ) {
      incident = await this.readIncidentOfAPage(options.triggeredByIncidentId!);
    }

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.AlertCreated &&
      options.triggeredByAlertId
    ) {
      alert = await this.readAlertOfAPage(options.triggeredByAlertId!);
    }

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.AlertEpisodeCreated &&
      options.triggeredByAlertEpisodeId
    ) {
      alertEpisode = await this.readAlertEpisodeOfAPage(
        options.triggeredByAlertEpisodeId!,
      );
    }

    let incidentEpisode: IncidentEpisode | null = null;

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.IncidentEpisodeCreated &&
      options.triggeredByIncidentEpisodeId
    ) {
      incidentEpisode = await this.readIncidentEpisodeOfAPage(
        options.triggeredByIncidentEpisodeId!,
      );
    }

    if (!incident && !alert && !alertEpisode && !incidentEpisode) {
      /*
       * The record the page names was deleted after the page read where it
       * stands: the person's log ends saying so (OnCallPageRecordGone), as a
       * log whose record the worker finds gone does, rather than in Error
       * (issue #8168). A page that names no record of its event type is bad
       * data, as it always was.
       */
      const namedRecordKind: string | null =
        this.getRecordKindNamedForEventType(options);

      if (namedRecordKind) {
        throw new OnCallPageRecordGoneException(namedRecordKind);
      }

      throw new BadDataException(ON_CALL_PAGE_RECORD_NOT_FOUND_MESSAGE);
    }

    /*
     * A page again (OnCallAcknowledgementTimeout) is about a record that was
     * acknowledged a while ago: its messages say it is still not resolved,
     * not that it was just created.
     */
    const pageAgain: OnCallPageAgainNotice | undefined =
      await this.readPageAgainNotice(options);

    /*
     * A page a person asked for from Slack or Microsoft Teams
     * (OnCallPersonPage) is often about a record created long before: its
     * messages say who paged, why this person - a team, a schedule - and
     * what they wrote, not that the record was just created. So does an
     * on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * who started which policy, and the level that pages this person.
     */
    const personPage: OnCallPersonPageNotice | undefined = pageAgain
      ? undefined
      : await this.readPersonPageNotice(options);

    /*
     * The language of the person it pages (Types/UserLanguage): their email,
     * text, push, Telegram and chat messages are written in it, and so is
     * their call, beside its English, for a voice of that language to speak
     * (#11066, buildOnCallPageCallRequest). English for a person who picked
     * none - and for every WhatsApp message, whose words Meta approved.
     */
    const translator: Translator = getServerTranslator(
      await UserLanguage.getLanguage(notificationRuleItem.userId),
    );

    /*
     * An observer's page (OnCallObserverPage) says so in every message: the
     * person is kept informed while others respond, and answering only says
     * they have seen it - nothing to escalate. A page again never is one.
     */
    const isObserverPage: boolean = pageAgain
      ? false
      : await this.readIsObserverPage(options);

    if (
      notificationRuleItem.userEmail?.email &&
      notificationRuleItem.userEmail?.isVerified
    ) {
      // send email for alert.

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        // create an error log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending email to ${notificationRuleItem.userEmail?.email.toString()}`;
        logTimelineItem.userEmailId = notificationRuleItem.userEmail.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const emailMessage: EmailMessage =
          await this.generateEmailTemplateForAlertCreated(
            notificationRuleItem.userEmail?.email,
            alert,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          );

        // send email.

        MailService.sendMail(emailMessage, {
          userOnCallLogTimelineId: updatedLog.id!,
          projectId: options.projectId,
          alertId: alert.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Email,
              ),
            }),
          );
      }

      // send email for incident
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        // create an error log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending email to ${notificationRuleItem.userEmail?.email.toString()}`;
        logTimelineItem.userEmailId = notificationRuleItem.userEmail.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const emailMessage: EmailMessage =
          await this.generateEmailTemplateForIncidentCreated(
            notificationRuleItem.userEmail?.email,
            incident,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          );

        // send email.

        MailService.sendMail(emailMessage, {
          userOnCallLogTimelineId: updatedLog.id!,
          projectId: options.projectId,
          incidentId: incident.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Email,
              ),
            }),
          );
      }

      // send email for alert episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending email to ${notificationRuleItem.userEmail?.email.toString()}`;
        logTimelineItem.userEmailId = notificationRuleItem.userEmail.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const emailMessage: EmailMessage =
          await this.generateEmailTemplateForAlertEpisodeCreated(
            notificationRuleItem.userEmail?.email,
            alertEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          );

        MailService.sendMail(emailMessage, {
          userOnCallLogTimelineId: updatedLog.id!,
          projectId: options.projectId,
          alertEpisodeId: alertEpisode.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Email,
              ),
            }),
          );
      }

      // send email for incident episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending email to ${notificationRuleItem.userEmail?.email.toString()}`;
        logTimelineItem.userEmailId = notificationRuleItem.userEmail.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const emailMessage: EmailMessage =
          await this.generateEmailTemplateForIncidentEpisodeCreated(
            notificationRuleItem.userEmail?.email,
            incidentEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          );

        /*
         * No incidentEpisodeId is passed: MailService.sendMail accepts the key
         * in its options type but never serialises it onto the request body, so
         * passing it would look like a link that does not exist.
         */
        MailService.sendMail(emailMessage, {
          userOnCallLogTimelineId: updatedLog.id!,
          projectId: options.projectId,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Email,
              ),
            }),
          );
      }
    }

    // if you have an email but is not verified, then create a log.
    if (
      notificationRuleItem.userEmail?.email &&
      !notificationRuleItem.userEmail?.isVerified
    ) {
      // create an error log, naming the method so its row shows which.
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.Email,
        address: notificationRuleItem.userEmail.email.toString(),
      });
      logTimelineItem.userEmailId = notificationRuleItem.userEmail.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send sms.
    if (notificationRuleItem.userSms?.phone && isSmsUsable) {
      //send sms for alert
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        // create an error log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending SMS to ${notificationRuleItem.userSms?.phone.toString()}.`;
        logTimelineItem.userSmsId = notificationRuleItem.userSms.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const smsMessage: SMS = await this.generateSmsTemplateForAlertCreated(
          notificationRuleItem.userSms.phone,
          alert,
          updatedLog.id!,
          pageAgain,
          personPage,
          isObserverPage,
          translator,
        );

        // send sms.

        SmsService.sendSms(smsMessage, {
          projectId: alert.projectId,
          customTwilioConfig: projectTwilioConfigForSms,
          userOnCallLogTimelineId: updatedLog.id!,
          alertId: alert.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.SMS,
              ),
            }),
          );
      }

      // send sms for incident
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        // create an error log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending SMS to ${notificationRuleItem.userSms?.phone.toString()}.`;
        logTimelineItem.userSmsId = notificationRuleItem.userSms.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const smsMessage: SMS =
          await this.generateSmsTemplateForIncidentCreated(
            notificationRuleItem.userSms.phone,
            incident,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          );

        // send sms.

        SmsService.sendSms(smsMessage, {
          projectId: incident.projectId,
          customTwilioConfig: projectTwilioConfigForSms,
          userOnCallLogTimelineId: updatedLog.id!,
          incidentId: incident.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.SMS,
              ),
            }),
          );
      }

      // send sms for alert episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending SMS to ${notificationRuleItem.userSms?.phone.toString()}.`;
        logTimelineItem.userSmsId = notificationRuleItem.userSms.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const smsMessage: SMS =
          await this.generateSmsTemplateForAlertEpisodeCreated(
            notificationRuleItem.userSms.phone,
            alertEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          );

        SmsService.sendSms(smsMessage, {
          projectId: alertEpisode.projectId,
          customTwilioConfig: projectTwilioConfigForSms,
          userOnCallLogTimelineId: updatedLog.id!,
          alertEpisodeId: alertEpisode.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.SMS,
              ),
            }),
          );
      }

      // send sms for incident episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending SMS to ${notificationRuleItem.userSms?.phone.toString()}.`;
        logTimelineItem.userSmsId = notificationRuleItem.userSms.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const smsMessage: SMS =
          await this.generateSmsTemplateForIncidentEpisodeCreated(
            notificationRuleItem.userSms.phone,
            incidentEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          );

        /*
         * SmsService accepts incidentEpisodeId but drops it on the floor when
         * building the request body, so it is deliberately not passed here.
         */
        SmsService.sendSms(smsMessage, {
          projectId: incidentEpisode.projectId,
          customTwilioConfig: projectTwilioConfigForSms,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.SMS,
              ),
            }),
          );
      }
    }

    if (notificationRuleItem.userSms?.phone && !isSmsUsable) {
      // create a log, naming the method so its row shows which.
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.SMS,
        address: notificationRuleItem.userSms.phone.toString(),
      });
      logTimelineItem.userSmsId = notificationRuleItem.userSms.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    if (
      notificationRuleItem.userWhatsApp?.phone &&
      notificationRuleItem.userWhatsApp?.isVerified
    ) {
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending WhatsApp message to ${notificationRuleItem.userWhatsApp?.phone.toString()}.`;
        logTimelineItem.userWhatsAppId = notificationRuleItem.userWhatsApp.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const whatsAppMessage: WhatsAppMessage =
          await this.generateWhatsAppTemplateForAlertCreated(
            notificationRuleItem.userWhatsApp.phone,
            alert,
            updatedLog.id!,
          );

        WhatsAppService.sendWhatsAppMessage(whatsAppMessage, {
          projectId: alert.projectId,
          alertId: alert.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.WhatsApp,
              ),
            }),
          );
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending WhatsApp message to ${notificationRuleItem.userWhatsApp?.phone.toString()}.`;
        logTimelineItem.userWhatsAppId = notificationRuleItem.userWhatsApp.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const whatsAppMessage: WhatsAppMessage =
          await this.generateWhatsAppTemplateForIncidentCreated(
            notificationRuleItem.userWhatsApp.phone,
            incident,
            updatedLog.id!,
          );

        WhatsAppService.sendWhatsAppMessage(whatsAppMessage, {
          projectId: incident.projectId,
          incidentId: incident.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.WhatsApp,
              ),
            }),
          );
      }

      // send WhatsApp for alert episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending WhatsApp message to ${notificationRuleItem.userWhatsApp?.phone.toString()}.`;
        logTimelineItem.userWhatsAppId = notificationRuleItem.userWhatsApp.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const whatsAppMessage: WhatsAppMessage =
          await this.generateWhatsAppTemplateForAlertEpisodeCreated(
            notificationRuleItem.userWhatsApp.phone,
            alertEpisode,
            updatedLog.id!,
          );

        WhatsAppService.sendWhatsAppMessage(whatsAppMessage, {
          projectId: alertEpisode.projectId,
          alertEpisodeId: alertEpisode.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.WhatsApp,
              ),
            }),
          );
      }

      // send WhatsApp for incident episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending WhatsApp message to ${notificationRuleItem.userWhatsApp?.phone.toString()}.`;
        logTimelineItem.userWhatsAppId = notificationRuleItem.userWhatsApp.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const whatsAppMessage: WhatsAppMessage =
          await this.generateWhatsAppTemplateForIncidentEpisodeCreated(
            notificationRuleItem.userWhatsApp.phone,
            incidentEpisode,
            updatedLog.id!,
          );

        /*
         * WhatsAppService accepts incidentEpisodeId but never writes it onto
         * the request body, so it is deliberately not passed here.
         */
        WhatsAppService.sendWhatsAppMessage(whatsAppMessage, {
          projectId: incidentEpisode.projectId,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.WhatsApp,
              ),
            }),
          );
      }
    }

    if (
      notificationRuleItem.userWhatsApp?.phone &&
      !notificationRuleItem.userWhatsApp?.isVerified
    ) {
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.WhatsApp,
        address: notificationRuleItem.userWhatsApp.phone.toString(),
      });
      logTimelineItem.userWhatsAppId = notificationRuleItem.userWhatsApp.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send Telegram.
    if (
      notificationRuleItem.userTelegram?.telegramChatId &&
      notificationRuleItem.userTelegram?.isVerified
    ) {
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending Telegram message.`;
        logTimelineItem.userTelegramId = notificationRuleItem.userTelegram.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const telegramMessage: TelegramMessage = {
          to: notificationRuleItem.userTelegram.telegramChatId,
          body: await this.generateTelegramBodyForAlertCreated(
            alert,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          ),
          parseMode: "HTML",
          disableWebPagePreview: true,
        };

        TelegramService.sendTelegramMessage(telegramMessage, {
          projectId: alert.projectId,
          alertId: alert.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Telegram,
              ),
            }),
          );
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending Telegram message.`;
        logTimelineItem.userTelegramId = notificationRuleItem.userTelegram.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const telegramMessage: TelegramMessage = {
          to: notificationRuleItem.userTelegram.telegramChatId,
          body: await this.generateTelegramBodyForIncidentCreated(
            incident,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          ),
          parseMode: "HTML",
          disableWebPagePreview: true,
        };

        TelegramService.sendTelegramMessage(telegramMessage, {
          projectId: incident.projectId,
          incidentId: incident.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Telegram,
              ),
            }),
          );
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending Telegram message.`;
        logTimelineItem.userTelegramId = notificationRuleItem.userTelegram.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const telegramMessage: TelegramMessage = {
          to: notificationRuleItem.userTelegram.telegramChatId,
          body: await this.generateTelegramBodyForAlertEpisodeCreated(
            alertEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          ),
          parseMode: "HTML",
          disableWebPagePreview: true,
        };

        TelegramService.sendTelegramMessage(telegramMessage, {
          projectId: alertEpisode.projectId,
          alertEpisodeId: alertEpisode.id!,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Telegram,
              ),
            }),
          );
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Sending Telegram message.`;
        logTimelineItem.userTelegramId = notificationRuleItem.userTelegram.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const telegramMessage: TelegramMessage = {
          to: notificationRuleItem.userTelegram.telegramChatId,
          body: await this.generateTelegramBodyForIncidentEpisodeCreated(
            incidentEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            translator,
            personPage,
          ),
          parseMode: "HTML",
          disableWebPagePreview: true,
        };

        /*
         * TelegramService accepts incidentEpisodeId but never writes it onto
         * the request body, so it is deliberately not passed here.
         */
        TelegramService.sendTelegramMessage(telegramMessage, {
          projectId: incidentEpisode.projectId,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Telegram,
              ),
            }),
          );
      }
    }

    if (
      notificationRuleItem.userTelegram &&
      !notificationRuleItem.userTelegram?.isVerified
    ) {
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.Telegram,
      });
      logTimelineItem.userTelegramId = notificationRuleItem.userTelegram.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send Slack.
    if (
      notificationRuleItem.userSlack?.slackUserId &&
      notificationRuleItem.userSlack?.isVerified
    ) {
      const attempted: boolean =
        await this.deliverWorkspaceDirectMessageForRule({
          workspaceType: WorkspaceType.Slack,
          methodId: notificationRuleItem.userSlack.id!,
          workspaceUserId: notificationRuleItem.userSlack.slackUserId,
          notificationRuleItem: notificationRuleItem,
          options: options,
          logTimelineItem: logTimelineItem,
          incident: incident,
          alert: alert,
          alertEpisode: alertEpisode,
          incidentEpisode: incidentEpisode,
          pageAgain: pageAgain,
          personPage: personPage,
          isObserverPage: isObserverPage,
          translator: translator,
        });

      deliveryAttempted = deliveryAttempted || attempted;
    }

    if (
      notificationRuleItem.userSlack &&
      !notificationRuleItem.userSlack?.isVerified
    ) {
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.Slack,
      });
      logTimelineItem.userSlackId = notificationRuleItem.userSlack.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send Microsoft Teams.
    if (
      notificationRuleItem.userMicrosoftTeams?.microsoftTeamsUserId &&
      notificationRuleItem.userMicrosoftTeams?.isVerified
    ) {
      const attempted: boolean =
        await this.deliverWorkspaceDirectMessageForRule({
          workspaceType: WorkspaceType.MicrosoftTeams,
          methodId: notificationRuleItem.userMicrosoftTeams.id!,
          workspaceUserId:
            notificationRuleItem.userMicrosoftTeams.microsoftTeamsUserId,
          notificationRuleItem: notificationRuleItem,
          options: options,
          logTimelineItem: logTimelineItem,
          incident: incident,
          alert: alert,
          alertEpisode: alertEpisode,
          incidentEpisode: incidentEpisode,
          pageAgain: pageAgain,
          personPage: personPage,
          isObserverPage: isObserverPage,
          translator: translator,
        });

      deliveryAttempted = deliveryAttempted || attempted;
    }

    if (
      notificationRuleItem.userMicrosoftTeams &&
      !notificationRuleItem.userMicrosoftTeams?.isVerified
    ) {
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.MicrosoftTeams,
      });
      logTimelineItem.userMicrosoftTeamsId =
        notificationRuleItem.userMicrosoftTeams.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send Mattermost.
    if (
      notificationRuleItem.userMattermost?.mattermostUserId &&
      notificationRuleItem.userMattermost?.isVerified
    ) {
      const attempted: boolean =
        await this.deliverWorkspaceDirectMessageForRule({
          workspaceType: WorkspaceType.Mattermost,
          methodId: notificationRuleItem.userMattermost.id!,
          workspaceUserId: notificationRuleItem.userMattermost.mattermostUserId,
          notificationRuleItem: notificationRuleItem,
          options: options,
          logTimelineItem: logTimelineItem,
          incident: incident,
          alert: alert,
          alertEpisode: alertEpisode,
          incidentEpisode: incidentEpisode,
          pageAgain: pageAgain,
          personPage: personPage,
          isObserverPage: isObserverPage,
          translator: translator,
        });

      deliveryAttempted = deliveryAttempted || attempted;
    }

    if (
      notificationRuleItem.userMattermost &&
      !notificationRuleItem.userMattermost?.isVerified
    ) {
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.Mattermost,
      });
      logTimelineItem.userMattermostId =
        notificationRuleItem.userMattermost.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send webhook.
    if (notificationRuleItem.userWebhook?.webhookUrl) {
      const webhookUrl: string = notificationRuleItem.userWebhook.webhookUrl;
      const webhookSecret: string | undefined =
        notificationRuleItem.userWebhook.secret;
      const userWebhookId: ObjectID = notificationRuleItem.userWebhook.id!;

      const dispatchWebhook: (params: {
        eventType: string;
        payload: JSONObject;
        entityId?: ObjectID;
        entityKind: "alert" | "incident" | "alertEpisode" | "incidentEpisode";
      }) => Promise<void> = async (params: {
        eventType: string;
        payload: JSONObject;
        entityId?: ObjectID;
        entityKind: "alert" | "incident" | "alertEpisode" | "incidentEpisode";
      }): Promise<void> => {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = getSendingWebhookMessage(
          notificationRuleItem.userWebhook?.name,
        );
        logTimelineItem.userWebhookId = userWebhookId;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const callbacksByKind: {
          alert?: { alertId?: ObjectID };
          incident?: { incidentId?: ObjectID };
        } = {};
        if (params.entityKind === "alert" && params.entityId) {
          callbacksByKind.alert = { alertId: params.entityId };
        } else if (params.entityKind === "incident" && params.entityId) {
          callbacksByKind.incident = { incidentId: params.entityId };
        }

        WebhookService.sendWebhook(
          {
            url: webhookUrl,
            eventType: params.eventType,
            payload: params.payload,
            secret: webhookSecret,
          },
          {
            projectId: options.projectId,
            userOnCallLogTimelineId: updatedLog.id!,
            userId: notificationRuleItem.userId!,
            onCallPolicyId: options.onCallPolicyId,
            onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
            teamId: options.userBelongsToTeamId,
            onCallDutyPolicyExecutionLogTimelineId:
              options.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: options.onCallScheduleId,
            ...callbacksByKind.alert,
            ...callbacksByKind.incident,
          },
        )
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Webhook,
              ),
            }),
          );
      };

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        await dispatchWebhook({
          eventType: "on-call.alert.created",
          entityKind: "alert",
          entityId: alert.id!,
          payload: {
            eventType: "on-call.alert.created",
            timestamp: new Date().toISOString(),
            projectId: alert.projectId?.toString() || "",
            userId: notificationRuleItem.userId!.toString(),
            alert: {
              id: alert.id?.toString() || "",
              title: alert.title || "",
              description: alert.description || "",
              alertNumber: alert.alertNumber || null,
              alertNumberWithPrefix: alert.alertNumberWithPrefix || null,
              severity: alert.alertSeverity?.name || null,
              state: alert.currentAlertState?.name || null,
            },
            onCallPolicyId: options.onCallPolicyId?.toString() || null,
            onCallPolicyEscalationRuleId:
              options.onCallPolicyEscalationRuleId?.toString() || null,
          },
        });
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        await dispatchWebhook({
          eventType: "on-call.incident.created",
          entityKind: "incident",
          entityId: incident.id!,
          payload: {
            eventType: "on-call.incident.created",
            timestamp: new Date().toISOString(),
            projectId: incident.projectId?.toString() || "",
            userId: notificationRuleItem.userId!.toString(),
            incident: {
              id: incident.id?.toString() || "",
              title: incident.title || "",
              description: incident.description || "",
              incidentNumber: incident.incidentNumber || null,
              incidentNumberWithPrefix:
                incident.incidentNumberWithPrefix || null,
              severity: incident.incidentSeverity?.name || null,
              state: incident.currentIncidentState?.name || null,
            },
            onCallPolicyId: options.onCallPolicyId?.toString() || null,
            onCallPolicyEscalationRuleId:
              options.onCallPolicyEscalationRuleId?.toString() || null,
          },
        });
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        await dispatchWebhook({
          eventType: "on-call.alertEpisode.created",
          entityKind: "alertEpisode",
          payload: {
            eventType: "on-call.alertEpisode.created",
            timestamp: new Date().toISOString(),
            projectId: alertEpisode.projectId?.toString() || "",
            userId: notificationRuleItem.userId!.toString(),
            alertEpisode: {
              id: alertEpisode.id?.toString() || "",
              title: alertEpisode.title || "",
              description: alertEpisode.description || "",
              episodeNumber: alertEpisode.episodeNumber || null,
              episodeNumberWithPrefix:
                alertEpisode.episodeNumberWithPrefix || null,
              severity: alertEpisode.alertSeverity?.name || null,
              state: alertEpisode.currentAlertState?.name || null,
            },
            onCallPolicyId: options.onCallPolicyId?.toString() || null,
            onCallPolicyEscalationRuleId:
              options.onCallPolicyEscalationRuleId?.toString() || null,
          },
        });
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        await dispatchWebhook({
          eventType: "on-call.incidentEpisode.created",
          entityKind: "incidentEpisode",
          payload: {
            eventType: "on-call.incidentEpisode.created",
            timestamp: new Date().toISOString(),
            projectId: incidentEpisode.projectId?.toString() || "",
            userId: notificationRuleItem.userId!.toString(),
            incidentEpisode: {
              id: incidentEpisode.id?.toString() || "",
              title: incidentEpisode.title || "",
              description: incidentEpisode.description || "",
              episodeNumber: incidentEpisode.episodeNumber || null,
              episodeNumberWithPrefix:
                incidentEpisode.episodeNumberWithPrefix || null,
              severity: incidentEpisode.incidentSeverity?.name || null,
              state: incidentEpisode.currentIncidentState?.name || null,
            },
            onCallPolicyId: options.onCallPolicyId?.toString() || null,
            onCallPolicyEscalationRuleId:
              options.onCallPolicyEscalationRuleId?.toString() || null,
          },
        });
      }
    }

    // send call.
    if (notificationRuleItem.userCall?.phone && isCallUsable) {
      // send call for alert
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        // create an error log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Making a call to ${notificationRuleItem.userCall?.phone.toString()}.`;
        logTimelineItem.userCallId = notificationRuleItem.userCall.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const callRequest: CallRequest =
          await this.generateCallTemplateForAlertCreated(
            notificationRuleItem.userCall?.phone,
            alert,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          );

        // send call.

        CallService.makeCall(callRequest, {
          projectId: alert.projectId,
          customTwilioConfig: projectTwilioConfigForCalls,
          userOnCallLogTimelineId: updatedLog.id!,
          alertId: alert.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Call,
              ),
            }),
          );
      }

      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        // send call for incident
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Making a call to ${notificationRuleItem.userCall?.phone.toString()}.`;
        logTimelineItem.userCallId = notificationRuleItem.userCall.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const callRequest: CallRequest =
          await this.generateCallTemplateForIncidentCreated(
            notificationRuleItem.userCall?.phone,
            incident,
            updatedLog.id!,
            pageAgain,
            personPage,
            isObserverPage,
            translator,
          );

        // send call.

        CallService.makeCall(callRequest, {
          projectId: incident.projectId,
          customTwilioConfig: projectTwilioConfigForCalls,
          userOnCallLogTimelineId: updatedLog.id!,
          incidentId: incident.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Call,
              ),
            }),
          );
      }

      // send call for alert episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Making a call to ${notificationRuleItem.userCall?.phone.toString()}.`;
        logTimelineItem.userCallId = notificationRuleItem.userCall.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const callRequest: CallRequest =
          await this.generateCallTemplateForAlertEpisodeCreated(
            notificationRuleItem.userCall?.phone,
            alertEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            personPage,
            translator,
          );

        CallService.makeCall(callRequest, {
          projectId: alertEpisode.projectId,
          customTwilioConfig: projectTwilioConfigForCalls,
          userOnCallLogTimelineId: updatedLog.id!,
          alertEpisodeId: alertEpisode.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Call,
              ),
            }),
          );
      }

      // send call for incident episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = `Making a call to ${notificationRuleItem.userCall?.phone.toString()}.`;
        logTimelineItem.userCallId = notificationRuleItem.userCall.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const callRequest: CallRequest =
          await this.generateCallTemplateForIncidentEpisodeCreated(
            notificationRuleItem.userCall?.phone,
            incidentEpisode,
            updatedLog.id!,
            pageAgain,
            isObserverPage,
            personPage,
            translator,
          );

        /*
         * CallService accepts incidentEpisodeId but never writes it onto the
         * request body, so it is deliberately not passed here.
         */
        CallService.makeCall(callRequest, {
          projectId: incidentEpisode.projectId,
          customTwilioConfig: projectTwilioConfigForCalls,
          userOnCallLogTimelineId: updatedLog.id!,
          userId: notificationRuleItem.userId!,
          onCallPolicyId: options.onCallPolicyId,
          onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
          teamId: options.userBelongsToTeamId,
          onCallDutyPolicyExecutionLogTimelineId:
            options.onCallDutyPolicyExecutionLogTimelineId,
          onCallScheduleId: options.onCallScheduleId,
        })
          .then(
            whenNotificationRequestAnswers({
              userOnCallLogTimelineId: updatedLog.id!,
            }),
          )
          .catch(
            whenNotificationRequestFails({
              userOnCallLogTimelineId: updatedLog.id!,
              fallbackStatusMessage: getOnCallSendFailedMessage(
                OnCallPageChannel.Call,
              ),
            }),
          );
      }
    }

    if (notificationRuleItem.userCall?.phone && !isCallUsable) {
      // create a log, naming the method so its row shows which.
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage = getOnCallTestPageNotVerifiedMessage({
        channel: OnCallPageChannel.Call,
        address: notificationRuleItem.userCall.phone.toString(),
      });
      logTimelineItem.userCallId = notificationRuleItem.userCall.id!;

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    // send to the custom channel.
    if (notificationRuleItem.customNotificationChannel?.isEnabled) {
      const attempted: boolean = await this.deliverCustomChannelPageForRule({
        notificationRuleItem: notificationRuleItem,
        options: options,
        incident: incident,
        alert: alert,
        alertEpisode: alertEpisode,
        incidentEpisode: incidentEpisode,
        pageAgain: pageAgain,
        personPage: personPage,
        isObserverPage: isObserverPage,
      });

      deliveryAttempted = deliveryAttempted || attempted;
    }

    if (
      notificationRuleItem.customNotificationChannel &&
      !notificationRuleItem.customNotificationChannel.isEnabled
    ) {
      /*
       * A channel turned off keeps its rules and sends nothing. Each page
       * it would have carried says so where the responder and an admin
       * read it, rather than vanishing.
       */
      const notSentRow: UserOnCallLogTimeline = this.buildLogTimelineItem(
        notificationRuleItem,
        options,
      );
      notSentRow.status = UserNotificationStatus.Error;
      notSentRow.statusMessage = `Not sent: ${notificationRuleItem.customNotificationChannel.name || "the custom channel"} is turned off.`;
      notSentRow.customNotificationChannelId =
        notificationRuleItem.customNotificationChannelId!;

      await UserOnCallLogTimelineService.create({
        data: notSentRow,
        props: {
          isRoot: true,
        },
      });
    }

    // send push notification.
    if (
      notificationRuleItem.userPush?.deviceToken &&
      notificationRuleItem.userPush?.isVerified
    ) {
      /*
       * This is the on-call paging path - the notification that exists to wake
       * somebody at 3am - so it is the only push in the product allowed to
       * override the ringer switch, and then only for a device whose owner
       * turned the option on, from a rule its owner left at Critical (a rule
       * set to Standard pages that severity quietly). Owner subscriptions and
       * note-posted notifications go out through UserNotificationSettingService
       * and never set this.
       */
      const isCriticalAlert: boolean = isCriticalPushNotification({
        pushNotificationLevel: notificationRuleItem.pushNotificationLevel,
        isDeviceCriticalAlertEnabled:
          notificationRuleItem.userPush.isCriticalAlertEnabled,
      });
      // send push notification for alert
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertCreated &&
        alert
      ) {
        // create a log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = this.getPushSendingStatusMessage(
          options.repeatNumber,
        );
        logTimelineItem.userPushId = notificationRuleItem.userPush.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const pushMessage: PushNotificationMessage =
          PushNotificationUtil.createAlertCreatedNotification({
            alertTitle: alert.title!,
            projectName:
              alert.project?.name || ProductBrandingText.getProductName(),
            alertViewLink: (
              await AlertService.getAlertLinkInDashboard(
                alert.projectId!,
                alert.id!,
              )
            ).toString(),
            ...(alert.alertNumber !== undefined && {
              alertNumber: alert.alertNumber,
            }),
            ...(alert.alertNumberWithPrefix && {
              alertNumberWithPrefix: alert.alertNumberWithPrefix,
            }),
            alertId: alert.id!.toString(),
            projectId: alert.projectId!.toString(),
            // A page again says it is still not resolved.
            pageAgain: pageAgain,
            // A person's page says who paged, and why you.
            personPage: personPage,
            // An observer's page says they are kept informed.
            isObserverPage: isObserverPage,
            // In the language of the person it pages.
            translator: translator,
          });

        pushMessage.isCriticalAlert = isCriticalAlert;
        pushMessage.criticalAlertSound =
          notificationRuleItem.userPush.criticalAlertSound;
        pushMessage.criticalAlertVolume =
          notificationRuleItem.userPush.criticalAlertVolume;
        /*
         * Acknowledge and Escalate under a responder's page, and "I've seen
         * it" under an observer's (PushNotificationCategory): the app's
         * Acknowledge acknowledges the record itself, which is not an
         * observer's to.
         */
        pushMessage.categoryId = getOnCallPagePushCategory({
          isObserverPage: isObserverPage,
        });

        // send push notification.
        PushNotificationService.sendPushNotification(
          {
            devices: [
              {
                token: notificationRuleItem.userPush.deviceToken!,
                ...(notificationRuleItem.userPush.deviceName && {
                  name: notificationRuleItem.userPush.deviceName,
                }),
              },
            ],
            message: pushMessage,
            deviceType: notificationRuleItem.userPush
              .deviceType! as PushDeviceType,
          },
          {
            projectId: options.projectId,
            userOnCallLogTimelineId: updatedLog.id!,
            alertId: alert.id!,
            userId: notificationRuleItem.userId!,
            onCallPolicyId: options.onCallPolicyId,
            onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
            teamId: options.userBelongsToTeamId,
            onCallDutyPolicyExecutionLogTimelineId:
              options.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: options.onCallScheduleId,
          },
        ).catch(
          whenSendFails({
            userOnCallLogTimelineId: updatedLog.id!,
            fallbackStatusMessage: getOnCallSendFailedMessage(
              OnCallPageChannel.Push,
            ),
          }),
        );
      }

      // send push notification for incident
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentCreated &&
        incident
      ) {
        // create a log.
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = this.getPushSendingStatusMessage(
          options.repeatNumber,
        );
        logTimelineItem.userPushId = notificationRuleItem.userPush.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const pushMessage: PushNotificationMessage =
          PushNotificationUtil.createIncidentCreatedNotification({
            incidentTitle: incident.title!,
            projectName:
              incident.project?.name || ProductBrandingText.getProductName(),
            incidentViewLink: (
              await IncidentService.getIncidentLinkInDashboard(
                incident.projectId!,
                incident.id!,
              )
            ).toString(),
            ...(incident.incidentNumber !== undefined && {
              incidentNumber: incident.incidentNumber,
            }),
            ...(incident.incidentNumberWithPrefix && {
              incidentNumberWithPrefix: incident.incidentNumberWithPrefix,
            }),
            incidentId: incident.id!.toString(),
            projectId: incident.projectId!.toString(),
            // A page again says it is still not resolved.
            pageAgain: pageAgain,
            // A person's page says who paged, and why you.
            personPage: personPage,
            // An observer's page says they are kept informed.
            isObserverPage: isObserverPage,
            // In the language of the person it pages.
            translator: translator,
          });

        pushMessage.isCriticalAlert = isCriticalAlert;
        pushMessage.criticalAlertSound =
          notificationRuleItem.userPush.criticalAlertSound;
        pushMessage.criticalAlertVolume =
          notificationRuleItem.userPush.criticalAlertVolume;
        /*
         * Acknowledge and Escalate under a responder's page, and "I've seen
         * it" under an observer's (PushNotificationCategory): the app's
         * Acknowledge acknowledges the record itself, which is not an
         * observer's to.
         */
        pushMessage.categoryId = getOnCallPagePushCategory({
          isObserverPage: isObserverPage,
        });

        // send push notification.
        PushNotificationService.sendPushNotification(
          {
            devices: [
              {
                token: notificationRuleItem.userPush.deviceToken!,
                ...(notificationRuleItem.userPush.deviceName && {
                  name: notificationRuleItem.userPush.deviceName,
                }),
              },
            ],
            message: pushMessage,
            deviceType: notificationRuleItem.userPush
              .deviceType! as PushDeviceType,
          },
          {
            projectId: options.projectId,
            userOnCallLogTimelineId: updatedLog.id!,
            incidentId: incident.id!,
            userId: notificationRuleItem.userId!,
            onCallPolicyId: options.onCallPolicyId,
            onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
            teamId: options.userBelongsToTeamId,
            onCallDutyPolicyExecutionLogTimelineId:
              options.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: options.onCallScheduleId,
          },
        ).catch(
          whenSendFails({
            userOnCallLogTimelineId: updatedLog.id!,
            fallbackStatusMessage: getOnCallSendFailedMessage(
              OnCallPageChannel.Push,
            ),
          }),
        );
      }

      // send push notification for alert episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.AlertEpisodeCreated &&
        alertEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = this.getPushSendingStatusMessage(
          options.repeatNumber,
        );
        logTimelineItem.userPushId = notificationRuleItem.userPush.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const pushMessage: PushNotificationMessage =
          PushNotificationUtil.createAlertEpisodeCreatedNotification({
            alertEpisodeTitle: alertEpisode.title!,
            projectName:
              alertEpisode.project?.name ||
              ProductBrandingText.getProductName(),
            alertEpisodeViewLink: (
              await AlertEpisodeService.getEpisodeLinkInDashboard(
                alertEpisode.projectId!,
                alertEpisode.id!,
              )
            ).toString(),
            ...(alertEpisode.episodeNumber !== undefined && {
              episodeNumber: alertEpisode.episodeNumber,
            }),
            ...(alertEpisode.episodeNumberWithPrefix && {
              episodeNumberWithPrefix: alertEpisode.episodeNumberWithPrefix,
            }),
            alertEpisodeId: alertEpisode.id!.toString(),
            projectId: alertEpisode.projectId!.toString(),
            // A page again says it is still not resolved.
            pageAgain: pageAgain,
            // A policy started by hand says who started it, and why you.
            personPage: personPage,
            // An observer's page says they are kept informed.
            isObserverPage: isObserverPage,
            // In the language of the person it pages.
            translator: translator,
          });

        pushMessage.isCriticalAlert = isCriticalAlert;
        pushMessage.criticalAlertSound =
          notificationRuleItem.userPush.criticalAlertSound;
        pushMessage.criticalAlertVolume =
          notificationRuleItem.userPush.criticalAlertVolume;
        /*
         * Acknowledge and Escalate under a responder's page, and "I've seen
         * it" under an observer's (PushNotificationCategory): the app's
         * Acknowledge acknowledges the record itself, which is not an
         * observer's to.
         */
        pushMessage.categoryId = getOnCallPagePushCategory({
          isObserverPage: isObserverPage,
        });

        PushNotificationService.sendPushNotification(
          {
            devices: [
              {
                token: notificationRuleItem.userPush.deviceToken!,
                ...(notificationRuleItem.userPush.deviceName && {
                  name: notificationRuleItem.userPush.deviceName,
                }),
              },
            ],
            message: pushMessage,
            deviceType: notificationRuleItem.userPush
              .deviceType! as PushDeviceType,
          },
          {
            projectId: options.projectId,
            userOnCallLogTimelineId: updatedLog.id!,
            alertEpisodeId: alertEpisode.id!,
            userId: notificationRuleItem.userId!,
            onCallPolicyId: options.onCallPolicyId,
            onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
            teamId: options.userBelongsToTeamId,
            onCallDutyPolicyExecutionLogTimelineId:
              options.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: options.onCallScheduleId,
          },
        ).catch(
          whenSendFails({
            userOnCallLogTimelineId: updatedLog.id!,
            fallbackStatusMessage: getOnCallSendFailedMessage(
              OnCallPageChannel.Push,
            ),
          }),
        );
      }

      // send push notification for incident episode
      if (
        options.userNotificationEventType ===
          UserNotificationEventType.IncidentEpisodeCreated &&
        incidentEpisode
      ) {
        deliveryAttempted = true;
        logTimelineItem.status = UserNotificationStatus.Sending;
        logTimelineItem.statusMessage = this.getPushSendingStatusMessage(
          options.repeatNumber,
        );
        logTimelineItem.userPushId = notificationRuleItem.userPush.id!;

        const updatedLog: UserOnCallLogTimeline =
          await UserOnCallLogTimelineService.create({
            data: logTimelineItem,
            props: {
              isRoot: true,
            },
          });

        const pushMessage: PushNotificationMessage =
          PushNotificationUtil.createIncidentEpisodeCreatedNotification({
            incidentEpisodeTitle: incidentEpisode.title!,
            projectName:
              incidentEpisode.project?.name ||
              ProductBrandingText.getProductName(),
            incidentEpisodeViewLink: (
              await IncidentEpisodeService.getEpisodeLinkInDashboard(
                incidentEpisode.projectId!,
                incidentEpisode.id!,
              )
            ).toString(),
            ...(incidentEpisode.episodeNumber !== undefined && {
              episodeNumber: incidentEpisode.episodeNumber,
            }),
            ...(incidentEpisode.episodeNumberWithPrefix && {
              episodeNumberWithPrefix: incidentEpisode.episodeNumberWithPrefix,
            }),
            incidentEpisodeId: incidentEpisode.id!.toString(),
            projectId: incidentEpisode.projectId!.toString(),
            // A page again says it is still not resolved.
            pageAgain: pageAgain,
            // A policy started by hand says who started it, and why you.
            personPage: personPage,
            // An observer's page says they are kept informed.
            isObserverPage: isObserverPage,
            // In the language of the person it pages.
            translator: translator,
          });

        pushMessage.isCriticalAlert = isCriticalAlert;
        pushMessage.criticalAlertSound =
          notificationRuleItem.userPush.criticalAlertSound;
        pushMessage.criticalAlertVolume =
          notificationRuleItem.userPush.criticalAlertVolume;
        /*
         * Acknowledge and Escalate under a responder's page, and "I've seen
         * it" under an observer's (PushNotificationCategory): the app's
         * Acknowledge acknowledges the record itself, which is not an
         * observer's to.
         */
        pushMessage.categoryId = getOnCallPagePushCategory({
          isObserverPage: isObserverPage,
        });

        PushNotificationService.sendPushNotification(
          {
            devices: [
              {
                token: notificationRuleItem.userPush.deviceToken!,
                ...(notificationRuleItem.userPush.deviceName && {
                  name: notificationRuleItem.userPush.deviceName,
                }),
              },
            ],
            message: pushMessage,
            deviceType: notificationRuleItem.userPush
              .deviceType! as PushDeviceType,
          },
          {
            projectId: options.projectId,
            userOnCallLogTimelineId: updatedLog.id!,
            userId: notificationRuleItem.userId!,
            onCallPolicyId: options.onCallPolicyId,
            onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
            teamId: options.userBelongsToTeamId,
            onCallDutyPolicyExecutionLogTimelineId:
              options.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: options.onCallScheduleId,
          },
        ).catch(
          whenSendFails({
            userOnCallLogTimelineId: updatedLog.id!,
            fallbackStatusMessage: getOnCallSendFailedMessage(
              OnCallPageChannel.Push,
            ),
          }),
        );
      }
    }

    if (
      notificationRuleItem.userPush?.deviceToken &&
      !notificationRuleItem.userPush?.isVerified
    ) {
      /*
       * A push device stops being verified when its push service or Expo
       * says it is gone (UserPushService.markWebPushSubscriptionAsGone,
       * markExpoPushTokenAsGone). "Device is not verified" told on-call
       * nothing they could act on; this says what to do.
       */
      logTimelineItem.status = UserNotificationStatus.Error;
      logTimelineItem.statusMessage =
        PushNotificationService.getNotSentToUnverifiedDeviceMessage(
          notificationRuleItem.userPush.deviceType,
        );

      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });
    }

    /*
     * The fell-through guard.
     *
     * Gap F was a whole class of lost pages: a contactable channel, an event
     * type that no block in that channel branched on, and therefore neither a
     * send nor an error row — the responder was simply never told, and nothing
     * anywhere recorded that. Rather than trust that every future event type
     * gets wired into all seven blocks, make the omission loud.
     *
     * The row is built fresh instead of reusing logTimelineItem: that instance
     * picks up an _id as soon as any block has created a row with it, and a
     * second create() with it would UPDATE that row rather than insert this one.
     */
    if (contactableChannels.length > 0 && !deliveryAttempted) {
      const statusMessage: string = `No notification template for ${options.userNotificationEventType} on ${contactableChannels.join(", ")}.`;

      const fellThroughRow: UserOnCallLogTimeline = this.buildLogTimelineItem(
        notificationRuleItem,
        options,
      );
      fellThroughRow.status = UserNotificationStatus.Error;
      fellThroughRow.statusMessage = statusMessage;

      await UserOnCallLogTimelineService.create({
        data: fellThroughRow,
        props: {
          isRoot: true,
        },
      });

      logger.error(
        `${statusMessage} User on-call log: ${options.userNotificationLogId.toString()}`,
      );
    }

    return deliveryAttempted;
  }

  /*
   * The Slack, Microsoft Teams and Mattermost halves of
   * deliverNotificationForRule. The three channels deliver the same way — the
   * same generated message blocks handed to the same direct-message sender,
   * with only the workspace type and the timeline method column differing — so
   * one helper carries them all instead of more copies of the per-event ladder
   * above.
   *
   * Returns whether a delivery was attempted. `false` means this event type
   * has no workspace template, and the caller's fell-through guard turns that
   * into a loud Error row rather than a silent nothing.
   */
  private async deliverWorkspaceDirectMessageForRule(data: {
    workspaceType: WorkspaceType;
    methodId: ObjectID;
    workspaceUserId: string;
    notificationRuleItem: Model;
    options: ExecuteNotificationRuleOptions;
    logTimelineItem: UserOnCallLogTimeline;
    incident: Incident | null;
    alert: Alert | null;
    alertEpisode: AlertEpisode | null;
    incidentEpisode: IncidentEpisode | null;
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined;
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined;
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined;
    // The language of the person it pages (OnCallPageWords).
    translator: Translator;
  }): Promise<boolean> {
    const channelDisplayName: string = getWorkspaceTypeDisplayName(
      data.workspaceType,
    );
    const options: ExecuteNotificationRuleOptions = data.options;

    /*
     * Resolve the event into the entity being paged about, the block
     * generator for it, and the ids the send should be correlated with. The
     * generator is deferred because the message embeds the timeline row id,
     * which does not exist until the row below is created.
     */
    let entityProjectId: ObjectID | undefined = undefined;
    let incidentId: ObjectID | undefined = undefined;
    let alertId: ObjectID | undefined = undefined;
    let alertEpisodeId: ObjectID | undefined = undefined;
    let incidentEpisodeId: ObjectID | undefined = undefined;
    let generateBlocks:
      | ((timelineId: ObjectID) => Promise<Array<WorkspaceMessageBlock>>)
      | null = null;
    let messageSummary: string = "";

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.IncidentCreated &&
      data.incident
    ) {
      const incident: Incident = data.incident;
      entityProjectId = incident.projectId;
      incidentId = incident.id!;
      messageSummary = data.pageAgain
        ? `On-call notification: incident still not resolved.`
        : data.isObserverPage
          ? `${getOnCallObserverPageLead(data.personPage)} about an incident.`
          : data.personPage
            ? `${getOnCallPersonPageCallSentence({ recordNoun: "incident", notice: data.personPage })}.`
            : `On-call notification: incident created.`;
      generateBlocks = (
        timelineId: ObjectID,
      ): Promise<Array<WorkspaceMessageBlock>> => {
        return this.generateWorkspaceMessageBlocksForIncidentCreated(
          incident,
          timelineId,
          data.pageAgain,
          data.personPage,
          data.isObserverPage,
          data.translator,
        );
      };
    }

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.AlertCreated &&
      data.alert
    ) {
      const alert: Alert = data.alert;
      entityProjectId = alert.projectId;
      alertId = alert.id!;
      messageSummary = data.pageAgain
        ? `On-call notification: alert still not resolved.`
        : data.isObserverPage
          ? `${getOnCallObserverPageLead(data.personPage)} about an alert.`
          : data.personPage
            ? `${getOnCallPersonPageCallSentence({ recordNoun: "alert", notice: data.personPage })}.`
            : `On-call notification: alert created.`;
      generateBlocks = (
        timelineId: ObjectID,
      ): Promise<Array<WorkspaceMessageBlock>> => {
        return this.generateWorkspaceMessageBlocksForAlertCreated(
          alert,
          timelineId,
          data.pageAgain,
          data.personPage,
          data.isObserverPage,
          data.translator,
        );
      };
    }

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.AlertEpisodeCreated &&
      data.alertEpisode
    ) {
      const alertEpisode: AlertEpisode = data.alertEpisode;
      entityProjectId = alertEpisode.projectId;
      alertEpisodeId = alertEpisode.id!;
      messageSummary = data.pageAgain
        ? `On-call notification: alert episode still not resolved.`
        : data.isObserverPage
          ? `${getOnCallObserverPageLead()} about an alert episode.`
          : data.personPage
            ? `${getOnCallPersonPageCallSentence({ recordNoun: "alert episode", notice: data.personPage })}.`
            : `On-call notification: alert episode created.`;
      generateBlocks = (
        timelineId: ObjectID,
      ): Promise<Array<WorkspaceMessageBlock>> => {
        return this.generateWorkspaceMessageBlocksForAlertEpisodeCreated(
          alertEpisode,
          timelineId,
          data.pageAgain,
          data.isObserverPage,
          data.translator,
          data.personPage,
        );
      };
    }

    if (
      options.userNotificationEventType ===
        UserNotificationEventType.IncidentEpisodeCreated &&
      data.incidentEpisode
    ) {
      const incidentEpisode: IncidentEpisode = data.incidentEpisode;
      entityProjectId = incidentEpisode.projectId;
      incidentEpisodeId = incidentEpisode.id!;
      messageSummary = data.pageAgain
        ? `On-call notification: incident episode still not resolved.`
        : data.isObserverPage
          ? `${getOnCallObserverPageLead()} about an incident episode.`
          : data.personPage
            ? `${getOnCallPersonPageCallSentence({ recordNoun: "incident episode", notice: data.personPage })}.`
            : `On-call notification: incident episode created.`;
      generateBlocks = (
        timelineId: ObjectID,
      ): Promise<Array<WorkspaceMessageBlock>> => {
        return this.generateWorkspaceMessageBlocksForIncidentEpisodeCreated(
          incidentEpisode,
          timelineId,
          data.pageAgain,
          data.isObserverPage,
          data.translator,
          data.personPage,
        );
      };
    }

    if (!generateBlocks) {
      return false;
    }

    data.logTimelineItem.status = UserNotificationStatus.Sending;
    data.logTimelineItem.statusMessage = `Sending ${channelDisplayName} message.`;

    if (data.workspaceType === WorkspaceType.Slack) {
      data.logTimelineItem.userSlackId = data.methodId;
    }

    if (data.workspaceType === WorkspaceType.MicrosoftTeams) {
      data.logTimelineItem.userMicrosoftTeamsId = data.methodId;
    }

    if (data.workspaceType === WorkspaceType.Mattermost) {
      data.logTimelineItem.userMattermostId = data.methodId;
    }

    const updatedLog: UserOnCallLogTimeline =
      await UserOnCallLogTimelineService.create({
        data: data.logTimelineItem,
        props: {
          isRoot: true,
        },
      });

    const messageBlocks: Array<WorkspaceMessageBlock> = await generateBlocks(
      updatedLog.id!,
    );

    /*
     * The page's notification: its headline and what it is about, read off
     * the message - "🚨 New incident assigned to you: INC-8 — Checkout is
     * down" - so a locked phone says why it buzzed.
     */
    const notificationText: string | undefined =
      WorkspaceNotificationText.fromBlocks(messageBlocks, {
        isFirstParagraphAHeadline: true,
      });

    /*
     * Fire-and-forget like every other channel: the sender flips the timeline
     * row to Sent / Error itself, and the .catch is the safety net for a
     * rejection raised before it gets that far.
     */
    WorkspaceUserNotificationService.sendDirectMessageToUser({
      projectId: entityProjectId || options.projectId,
      workspaceType: data.workspaceType,
      workspaceUserId: data.workspaceUserId,
      messageBlocks: messageBlocks,
      notificationText: notificationText,
      messageSummary: messageSummary,
      userId: data.notificationRuleItem.userId!,
      userOnCallLogTimelineId: updatedLog.id!,
      incidentId: incidentId,
      alertId: alertId,
      alertEpisodeId: alertEpisodeId,
      incidentEpisodeId: incidentEpisodeId,
      onCallPolicyId: options.onCallPolicyId,
      onCallPolicyEscalationRuleId: options.onCallPolicyEscalationRuleId,
      teamId: options.userBelongsToTeamId,
      onCallScheduleId: options.onCallScheduleId,
    }).catch(
      whenSendFails({
        userOnCallLogTimelineId: updatedLog.id!,
        fallbackStatusMessage:
          getOnCallWorkspaceSendFailedMessage(channelDisplayName),
      }),
    );

    return true;
  }

  /*
   * The custom channel half of deliverNotificationForRule: one request to the
   * channel's service, about the record the page is about, for the person
   * the rule belongs to - with the links that service calls back to
   * acknowledge, escalate or resolve (CustomNotificationChannelPayload).
   *
   * The title and message are the ones a push notification carries
   * (PushNotificationUtil), since a channel most often stands in for push:
   * the company's own app on the responder's phone.
   *
   * Returns whether a delivery was attempted. `false` means the event has no
   * record to send, and the caller's fell-through guard turns that into a
   * loud Error row rather than a silent nothing.
   */
  private async deliverCustomChannelPageForRule(data: {
    notificationRuleItem: Model;
    options: ExecuteNotificationRuleOptions;
    incident: Incident | null;
    alert: Alert | null;
    alertEpisode: AlertEpisode | null;
    incidentEpisode: IncidentEpisode | null;
    pageAgain: OnCallPageAgainNotice | undefined;
    /*
     * A page a person asked for (OnCallPersonPage), or a policy a person
     * started by hand (OnCallPolicyStartedByHand): its title and message say
     * who paged, as the push it stands in for does.
     */
    personPage?: OnCallPersonPageNotice | undefined;
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined;
  }): Promise<boolean> {
    const { notificationRuleItem, options } = data;

    const channelId: ObjectID | undefined =
      notificationRuleItem.customNotificationChannelId;
    const channelName: string =
      notificationRuleItem.customNotificationChannel?.name ||
      "the custom channel";

    if (!channelId) {
      return false;
    }

    const page: CustomChannelPagedRecord | null =
      await this.readCustomChannelPagedRecord(data);

    if (!page) {
      return false;
    }

    const logTimelineItem: UserOnCallLogTimeline = this.buildLogTimelineItem(
      notificationRuleItem,
      options,
    );
    logTimelineItem.status = UserNotificationStatus.Sending;
    logTimelineItem.statusMessage = `Sending to ${channelName}.`;
    logTimelineItem.customNotificationChannelId = channelId;

    const updatedLog: UserOnCallLogTimeline =
      await UserOnCallLogTimelineService.create({
        data: logTimelineItem,
        props: {
          isRoot: true,
        },
      });

    const { event, recordType } = getCustomChannelEventFor(
      options.userNotificationEventType,
    );

    const references: {
      team?: CustomChannelReference | undefined;
      onCallPolicy?: CustomChannelReference | undefined;
      escalationRule?: CustomChannelReference | undefined;
    } = await this.readCustomChannelReferences(options);

    const payload: JSONObject = buildCustomChannelPagePayload({
      event: event,
      notificationId: updatedLog.id!.toString(),
      sentAt: OneUptimeDate.getCurrentDate(),
      channel: {
        id: channelId.toString(),
        name: notificationRuleItem.customNotificationChannel?.name || "",
      },
      title: page.title,
      message: page.message,
      project: page.project,
      team: references.team,
      user: await this.readCustomChannelPerson(notificationRuleItem.userId!),
      recordType: recordType,
      record: page.record,
      onCallPolicy: references.onCallPolicy,
      escalationRule: references.escalationRule,
      isPageAgain: Boolean(data.pageAgain),
      isObserverPage: Boolean(data.isObserverPage),
      actions: await CustomChannelActionToken.getActionLinks(updatedLog.id!),
    });

    CustomNotificationChannelDeliveryService.send({
      customNotificationChannelId: channelId,
      eventType: event,
      payload: payload,
      projectId: options.projectId,
      userOnCallLogTimelineId: updatedLog.id!,
    }).catch(
      whenNotificationRequestFails({
        userOnCallLogTimelineId: updatedLog.id!,
        fallbackStatusMessage:
          getOnCallCustomChannelSendFailedMessage(channelName),
      }),
    );

    return true;
  }

  // The record a page to a custom channel is about, with its push wording.
  private async readCustomChannelPagedRecord(data: {
    options: ExecuteNotificationRuleOptions;
    incident: Incident | null;
    alert: Alert | null;
    alertEpisode: AlertEpisode | null;
    incidentEpisode: IncidentEpisode | null;
    pageAgain: OnCallPageAgainNotice | undefined;
    // A person's page, or a policy started by hand: who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined;
    // An observer's page (OnCallObserverPage): worded for their information.
    isObserverPage?: boolean | undefined;
  }): Promise<CustomChannelPagedRecord | null> {
    const eventType: UserNotificationEventType =
      data.options.userNotificationEventType;

    if (
      eventType === UserNotificationEventType.IncidentCreated &&
      data.incident
    ) {
      const incident: Incident = data.incident;
      const url: string = (
        await IncidentService.getIncidentLinkInDashboard(
          incident.projectId!,
          incident.id!,
        )
      ).toString();
      const projectName: string =
        incident.project?.name || ProductBrandingText.getProductName();
      const push: PushNotificationMessage =
        PushNotificationUtil.createIncidentCreatedNotification({
          incidentTitle: incident.title || "",
          projectName: projectName,
          incidentViewLink: url,
          ...(incident.incidentNumber !== undefined && {
            incidentNumber: incident.incidentNumber,
          }),
          ...(incident.incidentNumberWithPrefix && {
            incidentNumberWithPrefix: incident.incidentNumberWithPrefix,
          }),
          incidentId: incident.id!.toString(),
          projectId: incident.projectId!.toString(),
          pageAgain: data.pageAgain,
          personPage: data.personPage,
          isObserverPage: data.isObserverPage,
        });

      return {
        title: push.title || "",
        message: push.body || "",
        project: { id: incident.projectId!.toString(), name: projectName },
        record: {
          id: incident.id!.toString(),
          number:
            incident.incidentNumberWithPrefix ||
            (incident.incidentNumber ? `#${incident.incidentNumber}` : ""),
          title: incident.title || "",
          description: incident.description || "",
          severity: incident.incidentSeverity?.name || "",
          state: incident.currentIncidentState?.name || "",
          url: url,
        },
      };
    }

    if (eventType === UserNotificationEventType.AlertCreated && data.alert) {
      const alert: Alert = data.alert;
      const url: string = (
        await AlertService.getAlertLinkInDashboard(alert.projectId!, alert.id!)
      ).toString();
      const projectName: string =
        alert.project?.name || ProductBrandingText.getProductName();
      const push: PushNotificationMessage =
        PushNotificationUtil.createAlertCreatedNotification({
          alertTitle: alert.title || "",
          projectName: projectName,
          alertViewLink: url,
          ...(alert.alertNumber !== undefined && {
            alertNumber: alert.alertNumber,
          }),
          ...(alert.alertNumberWithPrefix && {
            alertNumberWithPrefix: alert.alertNumberWithPrefix,
          }),
          alertId: alert.id!.toString(),
          projectId: alert.projectId!.toString(),
          pageAgain: data.pageAgain,
          personPage: data.personPage,
          isObserverPage: data.isObserverPage,
        });

      return {
        title: push.title || "",
        message: push.body || "",
        project: { id: alert.projectId!.toString(), name: projectName },
        record: {
          id: alert.id!.toString(),
          number:
            alert.alertNumberWithPrefix ||
            (alert.alertNumber ? `#${alert.alertNumber}` : ""),
          title: alert.title || "",
          description: alert.description || "",
          severity: alert.alertSeverity?.name || "",
          state: alert.currentAlertState?.name || "",
          url: url,
        },
      };
    }

    if (
      eventType === UserNotificationEventType.AlertEpisodeCreated &&
      data.alertEpisode
    ) {
      const alertEpisode: AlertEpisode = data.alertEpisode;
      const url: string = (
        await AlertEpisodeService.getEpisodeLinkInDashboard(
          alertEpisode.projectId!,
          alertEpisode.id!,
        )
      ).toString();
      const projectName: string =
        alertEpisode.project?.name || ProductBrandingText.getProductName();
      const push: PushNotificationMessage =
        PushNotificationUtil.createAlertEpisodeCreatedNotification({
          alertEpisodeTitle: alertEpisode.title || "",
          projectName: projectName,
          alertEpisodeViewLink: url,
          ...(alertEpisode.episodeNumber !== undefined && {
            episodeNumber: alertEpisode.episodeNumber,
          }),
          ...(alertEpisode.episodeNumberWithPrefix && {
            episodeNumberWithPrefix: alertEpisode.episodeNumberWithPrefix,
          }),
          alertEpisodeId: alertEpisode.id!.toString(),
          projectId: alertEpisode.projectId!.toString(),
          pageAgain: data.pageAgain,
          personPage: data.personPage,
          isObserverPage: data.isObserverPage,
        });

      return {
        title: push.title || "",
        message: push.body || "",
        project: { id: alertEpisode.projectId!.toString(), name: projectName },
        record: {
          id: alertEpisode.id!.toString(),
          number:
            alertEpisode.episodeNumberWithPrefix ||
            (alertEpisode.episodeNumber
              ? `#${alertEpisode.episodeNumber}`
              : ""),
          title: alertEpisode.title || "",
          description: alertEpisode.description || "",
          severity: alertEpisode.alertSeverity?.name || "",
          state: alertEpisode.currentAlertState?.name || "",
          url: url,
        },
      };
    }

    if (
      eventType === UserNotificationEventType.IncidentEpisodeCreated &&
      data.incidentEpisode
    ) {
      const incidentEpisode: IncidentEpisode = data.incidentEpisode;
      const url: string = (
        await IncidentEpisodeService.getEpisodeLinkInDashboard(
          incidentEpisode.projectId!,
          incidentEpisode.id!,
        )
      ).toString();
      const projectName: string =
        incidentEpisode.project?.name || ProductBrandingText.getProductName();
      const push: PushNotificationMessage =
        PushNotificationUtil.createIncidentEpisodeCreatedNotification({
          incidentEpisodeTitle: incidentEpisode.title || "",
          projectName: projectName,
          incidentEpisodeViewLink: url,
          ...(incidentEpisode.episodeNumber !== undefined && {
            episodeNumber: incidentEpisode.episodeNumber,
          }),
          ...(incidentEpisode.episodeNumberWithPrefix && {
            episodeNumberWithPrefix: incidentEpisode.episodeNumberWithPrefix,
          }),
          incidentEpisodeId: incidentEpisode.id!.toString(),
          projectId: incidentEpisode.projectId!.toString(),
          pageAgain: data.pageAgain,
          personPage: data.personPage,
          isObserverPage: data.isObserverPage,
        });

      return {
        title: push.title || "",
        message: push.body || "",
        project: {
          id: incidentEpisode.projectId!.toString(),
          name: projectName,
        },
        record: {
          id: incidentEpisode.id!.toString(),
          number:
            incidentEpisode.episodeNumberWithPrefix ||
            (incidentEpisode.episodeNumber
              ? `#${incidentEpisode.episodeNumber}`
              : ""),
          title: incidentEpisode.title || "",
          description: incidentEpisode.description || "",
          severity: incidentEpisode.incidentSeverity?.name || "",
          state: incidentEpisode.currentIncidentState?.name || "",
          url: url,
        },
      };
    }

    return null;
  }

  // The person a page to a custom channel is for, as its service is told.
  private async readCustomChannelPerson(
    userId: ObjectID,
  ): Promise<CustomChannelPerson> {
    const user: User | null = await UserService.findOneById({
      id: userId,
      select: {
        _id: true,
        name: true,
        email: true,
      },
      props: {
        isRoot: true,
      },
    });

    return {
      id: userId.toString(),
      name: user?.name?.toString() || "",
      email: user?.email?.toString() || "",
    };
  }

  /*
   * The team, policy and escalation rule a page came through, by id and
   * name. Best effort: a name that cannot be read is left empty rather than
   * failing the page.
   */
  private async readCustomChannelReferences(
    options: ExecuteNotificationRuleOptions,
  ): Promise<{
    team?: CustomChannelReference | undefined;
    onCallPolicy?: CustomChannelReference | undefined;
    escalationRule?: CustomChannelReference | undefined;
  }> {
    const toReference: (
      id: ObjectID | undefined,
      name: string | undefined,
    ) => CustomChannelReference | undefined = (
      id: ObjectID | undefined,
      name: string | undefined,
    ): CustomChannelReference | undefined => {
      return id ? { id: id.toString(), name: name || "" } : undefined;
    };

    let teamName: string | undefined = undefined;
    let policyName: string | undefined = undefined;
    let escalationRuleName: string | undefined = undefined;

    try {
      if (options.userBelongsToTeamId) {
        teamName = (
          await TeamService.findOneById({
            id: options.userBelongsToTeamId,
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        )?.name;
      }

      if (options.onCallPolicyId) {
        policyName = (
          await OnCallDutyPolicyService.findOneById({
            id: options.onCallPolicyId,
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        )?.name;
      }

      if (options.onCallPolicyEscalationRuleId) {
        escalationRuleName = (
          await OnCallDutyPolicyEscalationRuleService.findOneById({
            id: options.onCallPolicyEscalationRuleId,
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        )?.name;
      }
    } catch (err) {
      logger.error(err);
    }

    return {
      team: toReference(options.userBelongsToTeamId, teamName),
      onCallPolicy: toReference(options.onCallPolicyId, policyName),
      escalationRule: toReference(
        options.onCallPolicyEscalationRuleId,
        escalationRuleName,
      ),
    };
  }

  /*
   * The channels this rule could actually reach the user on, by display name.
   *
   * These are the same gates each channel block opens with, so an empty list
   * means "this rule can contact nobody" — a rule whose method was
   * cascade-deleted, say — and a non-empty one means a page was expected to go
   * out. Webhooks have no verification concept at all (UserWebhook has no
   * isVerified column), so presence of a URL is the whole gate there.
   */
  private getContactableChannelNames(
    notificationRuleItem: Model,
    allowUnverifiedAdminPhoneNotifications: boolean = false,
  ): Array<string> {
    const channels: Array<string> = [];

    if (
      notificationRuleItem.userEmail?.email &&
      notificationRuleItem.userEmail?.isVerified
    ) {
      channels.push("Email");
    }

    if (
      notificationRuleItem.userSms?.phone &&
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: notificationRuleItem.userSms?.isVerified,
        isAddedByAdmin: notificationRuleItem.userSms?.isAddedByAdmin,
        allowUnverifiedAdminPhoneNotifications:
          allowUnverifiedAdminPhoneNotifications,
      })
    ) {
      channels.push("SMS");
    }

    if (
      notificationRuleItem.userWhatsApp?.phone &&
      notificationRuleItem.userWhatsApp?.isVerified
    ) {
      channels.push("WhatsApp");
    }

    if (
      notificationRuleItem.userTelegram?.telegramChatId &&
      notificationRuleItem.userTelegram?.isVerified
    ) {
      channels.push("Telegram");
    }

    if (
      notificationRuleItem.userSlack?.slackUserId &&
      notificationRuleItem.userSlack?.isVerified
    ) {
      channels.push("Slack");
    }

    if (
      notificationRuleItem.userMicrosoftTeams?.microsoftTeamsUserId &&
      notificationRuleItem.userMicrosoftTeams?.isVerified
    ) {
      channels.push("Microsoft Teams");
    }

    if (
      notificationRuleItem.userMattermost?.mattermostUserId &&
      notificationRuleItem.userMattermost?.isVerified
    ) {
      channels.push("Mattermost");
    }

    if (notificationRuleItem.userWebhook?.webhookUrl) {
      channels.push("Webhook");
    }

    // A channel is nobody's to verify: on is the whole gate.
    if (notificationRuleItem.customNotificationChannel?.isEnabled) {
      channels.push(CUSTOM_CHANNEL_METHOD_LABEL);
    }

    if (
      notificationRuleItem.userCall?.phone &&
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: notificationRuleItem.userCall?.isVerified,
        isAddedByAdmin: notificationRuleItem.userCall?.isAddedByAdmin,
        allowUnverifiedAdminPhoneNotifications:
          allowUnverifiedAdminPhoneNotifications,
      })
    ) {
      channels.push("Call");
    }

    if (
      notificationRuleItem.userPush?.deviceToken &&
      notificationRuleItem.userPush?.isVerified
    ) {
      channels.push("Push");
    }

    return channels;
  }

  /*
   * Page a responder who has NO notification rule matching what just fired.
   *
   * Zero matching rules is indistinguishable from "never configured" unless the
   * user said otherwise, so the caller (UserOnCallLogService.onCreateSuccess)
   * checks for an explicit opt-out row first and only reaches here when the
   * silence looks accidental. Reaching a human on whatever they have verified
   * beats honouring a configuration they never made.
   *
   * Nothing here observes delivery success: every send below is fire-and-forget
   * (see deliverNotificationForRule), so `notified` means "a page was handed to
   * the sender", not "a phone rang".
   *
   * The three ways this can end are spelled out in FallbackNotificationOutcome,
   * and the caller must branch on them rather than on `notified` alone: only
   * NoUsableNotificationMethod describes a responder who cannot be reached, and
   * only that one is safe to record as a terminal status.
   */
  @CaptureSpan()
  public async executeFallbackNotification(
    options: ExecuteFallbackNotificationOptions,
  ): Promise<FallbackNotificationResult> {
    /*
     * Claim the log under the reserved fallback key before doing anything, so
     * two overlapping cron ticks cannot both fall back and double-page the same
     * responder for one escalation.
     *
     * As a rule's claim is (executeNotificationRuleItem, issue #8469): kept in
     * flight while the fallback is on its way (OnCallRuleClaimsInFlight), and
     * given back when it fails, for a reason a retry can outlast, before
     * anything of it reached a sender (OnCallSendAttempt) - reading whether
     * the person is a member, or their methods - so the fallback is tried
     * again rather than lost. It has no rule of its own to look for rows of:
     * any notification of the log since the claim is its own.
     */
    const claim: OnCallRuleClaimInFlight = {
      claimKey: FALLBACK_NOTIFICATION_CLAIM_KEY,
      ruleId: "",
      claimedAt: OneUptimeDate.getCurrentDate(),
      owed: false,
    };

    await OnCallRuleClaimsInFlight.keep(options.userOnCallLogId, claim);

    const claimed: boolean =
      await UserOnCallLogService.claimNotificationExecution({
        userOnCallLogId: options.userOnCallLogId,
        claimKey: FALLBACK_NOTIFICATION_CLAIM_KEY,
        claimedAt: claim.claimedAt,
      });

    if (!claimed) {
      await OnCallRuleClaimsInFlight.forget(options.userOnCallLogId);

      /*
       * A concurrent run already fell back for this log; it owns everything
       * that happens next, including the log's final status. Reported as the
       * transient outcome rather than as "no usable method", because the
       * caller's response to the latter is a terminal Error — which would
       * stamp "this responder is unreachable" over a page that is in flight.
       */
      return {
        outcome: FallbackNotificationOutcome.DeliveryFailed,
        notified: false,
        channelsUsed: [],
        isHeldByAnotherRun: true,
      };
    }

    const attempt: OnCallSendAttempt = OnCallSendAttempt.begin();
    let result: FallbackNotificationResult;

    try {
      result = await attempt.run((): Promise<FallbackNotificationResult> => {
        return this.sendClaimedFallbackNotification(options);
      });
    } catch (err) {
      const isTriedAgain: boolean =
        !(err instanceof OnCallPageRecordGoneException) &&
        OnCallRunFailure.classify(err) !== OnCallRunFailureKind.Permanent;

      if (attempt.handedToASender || !isTriedAgain) {
        await OnCallRuleClaimsInFlight.forget(options.userOnCallLogId);
        throw err;
      }

      await this.giveBackNotificationRuleClaim({
        claim: claim,
        logId: options.userOnCallLogId,
      });

      return {
        outcome: FallbackNotificationOutcome.DeliveryFailed,
        notified: false,
        channelsUsed: [],
        toTryAgainAfter: err,
      };
    }

    await OnCallRuleClaimsInFlight.forget(options.userOnCallLogId);

    return result;
  }

  /*
   * The fallback, once claimed (executeFallbackNotification): the person
   * still a member, their verified methods, and one delivery on each. A
   * delivery that failed is logged and the next one tried; when none went
   * out and one failed for a reason a retry can outlast, that failure is
   * thrown, so the fallback is tried again rather than ended (issue #8469).
   */
  private async sendClaimedFallbackNotification(
    options: ExecuteFallbackNotificationOptions,
  ): Promise<FallbackNotificationResult> {
    /*
     * Nothing is delivered on a project's behalf to somebody who is not a
     * member of it (ProjectMembership), however the fallback was reached: a
     * method a person who has left still holds is never used. Read from the
     * database; a failed read throws, and the caller records the fallback as
     * failed rather than sending.
     */
    if (
      !(await ProjectMembership.isMember({
        projectId: options.projectId,
        userId: options.userId,
      }))
    ) {
      return {
        outcome: FallbackNotificationOutcome.NotAProjectMember,
        notified: false,
        channelsUsed: [],
      };
    }

    const fallbackRules: Array<FallbackRule> =
      await this.chooseFallbackChannels(options);

    if (fallbackRules.length === 0) {
      logger.warn(
        `On-call fallback found no usable notification method for user ${options.userId.toString()} in project ${options.projectId.toString()} (${options.severityName} ${options.ruleType}). The page cannot be delivered.`,
      );

      return {
        outcome: FallbackNotificationOutcome.NoUsableNotificationMethod,
        notified: false,
        channelsUsed: [],
      };
    }

    const channelsUsed: Array<string> = [];
    let anAttemptFailed: boolean = false;
    // The last delivery that threw, if one did.
    let lastDeliveryError: unknown = null;

    /*
     * One delivery call per channel, never a loop inside one call: the timeline
     * row is a single mutable object inside deliverNotificationForRule, and a
     * second create() with it would UPDATE the row the first channel wrote
     * instead of inserting a second one — the second page would vanish from the
     * timeline and, worse, overwrite the first one's status.
     */
    for (const fallbackRule of fallbackRules) {
      try {
        const dispatched: boolean = await this.deliverNotificationForRule(
          fallbackRule.rule,
          options,
        );

        /*
         * Only a genuine dispatch earns a place in channelsUsed. The channel
         * names in here are read back to the operator as "notified via fallback
         * (Push, Email)", so a name added merely because the call resolved is a
         * lie in the one place somebody looks to find out whether the responder
         * was reached — and deliverNotificationForRule resolves perfectly
         * happily when no block claimed the event type.
         */
        if (dispatched) {
          channelsUsed.push(fallbackRule.channelName);
        } else {
          anAttemptFailed = true;

          logger.error(
            `On-call fallback dispatched nothing on ${fallbackRule.channelName} for user ${options.userId.toString()}: no notification template matched ${options.userNotificationEventType}.`,
          );
        }
      } catch (err) {
        anAttemptFailed = true;
        lastDeliveryError = err;

        logger.error(
          `On-call fallback failed to deliver on ${fallbackRule.channelName} for user ${options.userId.toString()}.`,
        );
        logger.error(err);
      }
    }

    if (channelsUsed.length > 0) {
      return {
        outcome: FallbackNotificationOutcome.Delivered,
        notified: true,
        channelsUsed: channelsUsed,
      };
    }

    /*
     * Not one channel carried a page, and one failed for a reason a retry
     * can outlast - the database lost as it wrote the notification: the
     * fallback is tried again (executeFallbackNotification gives its claim
     * back when nothing reached a sender), rather than ended as failed.
     */
    if (
      lastDeliveryError &&
      !(lastDeliveryError instanceof OnCallPageRecordGoneException) &&
      OnCallRunFailure.classify(lastDeliveryError) !==
        OnCallRunFailureKind.Permanent
    ) {
      throw lastDeliveryError;
    }

    /*
     * There were channels to try and not one of them carried a page. That is
     * emphatically not the "responder has no notification method" case —
     * chooseFallbackChannels returns only verified, project-enabled methods, so
     * the responder is reachable and today simply failed to be reached.
     *
     * anAttemptFailed is necessarily true on this line, since every path
     * through the loop that does not push a channel sets it. It is read rather
     * than assumed so that a future channel that can finish without either
     * dispatching or failing degrades into the transient outcome instead of
     * silently telling the operator the responder has nothing configured.
     */
    return {
      outcome: anAttemptFailed
        ? FallbackNotificationOutcome.DeliveryFailed
        : FallbackNotificationOutcome.NoUsableNotificationMethod,
      notified: false,
      channelsUsed: [],
    };
  }

  /*
   * WHAT THE FALLBACK WOULD PAGE A PERSON BY, without paging them: what
   * chooseFallbackChannels picks, read and not sent, with no claim on any
   * log. A test page's preview (OnCallTestPageService.getPersonPreview)
   * lists and prices these for a person with no rule for its severity, so
   * what the dialog says a test sends - and what it costs - is what the
   * fallback then sends (#7262). Like chooseFallbackChannels, it asks
   * nothing of the person's membership or of the project's fallback switch:
   * its caller does, as executeFallbackNotification's caller does.
   */
  @CaptureSpan()
  public async getFallbackRules(
    recipient: FallbackRecipient,
  ): Promise<Array<FallbackRule>> {
    return await this.chooseFallbackChannels(recipient);
  }

  /*
   * The workspaces the project's connection to is not working. One that
   * cannot be read is logged, and the methods are used as they were: the
   * send says what became of them.
   */
  private async getNotWorkingWorkspaceTypes(
    projectId: ObjectID,
  ): Promise<ReadonlySet<WorkspaceType>> {
    try {
      return await WorkspaceProjectAuthTokenService.getNotWorkingWorkspaceTypes(
        projectId,
      );
    } catch (err) {
      logger.error(err);
      return new Set<WorkspaceType>();
    }
  }

  /*
   * Pick what to page the user on, and build an unsaved rule for each choice.
   *
   * Zero-cost channels win: push, email, Slack, Microsoft Teams and Mattermost
   * reach the most people for no money and no billing surprise, and there is
   * no reason to pick between them, so a user who has several gets all of them. Only a
   * user with none of these is worth spending on, and then just once, in
   * escalating-intrusiveness order. Slack, Microsoft Teams and Mattermost
   * count only while the project's connection to them works (#13053, #13055).
   *
   * Paid channels are additionally gated on the project's own enable flags.
   * SmsService and CallService enforce those at send time, but WhatsApp and
   * Telegram only check them when a method is created — so a project that
   * switched WhatsApp off would still be billed by a fallback that did not look.
   */
  private async chooseFallbackChannels(
    options: FallbackRecipient,
  ): Promise<Array<FallbackRule>> {
    const chosen: Array<FallbackRule> = [];

    /*
     * No push while the server has push turned off (PushNotificationsTurnedOff):
     * a device nothing is pushed to would stand in for the channels that
     * could reach the responder. A switch that cannot be read leaves the
     * fallback as it was; the push sender refuses on its own then.
     */
    let isPushTurnedOff: boolean = false;

    try {
      isPushTurnedOff =
        await GlobalConfigService.getPushNotificationsTurnedOff();
    } catch (err) {
      logger.error(err);
    }

    const userPush: UserPush | null = isPushTurnedOff
      ? null
      : await UserPushService.findOneBy({
          query: {
            projectId: options.projectId,
            userId: options.userId,
            isVerified: true,
          },
          select: {
            _id: true,
            deviceToken: true,
            deviceType: true,
            isVerified: true,
            // What a test page's preview calls it, for the person themselves.
            deviceName: true,
          },
          props: {
            isRoot: true,
          },
        });

    if (userPush) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userPush = userPush;
      rule.userPushId = userPush.id!;
      chosen.push({ channelName: "Push", rule: rule });
    }

    const userEmail: UserEmail | null = await UserEmailService.findOneBy({
      query: {
        projectId: options.projectId,
        userId: options.userId,
        isVerified: true,
      },
      select: {
        _id: true,
        email: true,
        isVerified: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (userEmail) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userEmail = userEmail;
      rule.userEmailId = userEmail.id!;
      chosen.push({ channelName: "Email", rule: rule });
    }

    const userSlack: UserSlack | null = await UserSlackService.findOneBy({
      query: {
        projectId: options.projectId,
        userId: options.userId,
        isVerified: true,
      },
      select: {
        _id: true,
        slackUserId: true,
        slackUserName: true,
        isVerified: true,
      },
      props: {
        isRoot: true,
      },
    });

    const userMicrosoftTeams: UserMicrosoftTeams | null =
      await UserMicrosoftTeamsService.findOneBy({
        query: {
          projectId: options.projectId,
          userId: options.userId,
          isVerified: true,
        },
        select: {
          _id: true,
          microsoftTeamsUserId: true,
          microsoftTeamsUserName: true,
          isVerified: true,
        },
        props: {
          isRoot: true,
        },
      });

    const userMattermost: UserMattermost | null =
      await UserMattermostService.findOneBy({
        query: {
          projectId: options.projectId,
          userId: options.userId,
          isVerified: true,
        },
        select: {
          _id: true,
          mattermostUserId: true,
          mattermostUserName: true,
          isVerified: true,
        },
        props: {
          isRoot: true,
        },
      });

    /*
     * A person's Slack, Microsoft Teams or Mattermost method reaches nobody
     * while the project's connection to that workspace is not working
     * (#12939, #13055): Slack uninstalled, a token revoked. The method is
     * kept, still verified, for when a Project Admin connects again, and
     * skipped here, so the fallback goes on to what does reach the person -
     * a paid channel when nothing else is left (#13053).
     */
    const notWorking: ReadonlySet<WorkspaceType> =
      userSlack || userMicrosoftTeams || userMattermost
        ? await this.getNotWorkingWorkspaceTypes(options.projectId)
        : new Set<WorkspaceType>();

    if (userSlack && !notWorking.has(WorkspaceType.Slack)) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userSlack = userSlack;
      rule.userSlackId = userSlack.id!;
      chosen.push({ channelName: "Slack", rule: rule });
    }

    if (userMicrosoftTeams && !notWorking.has(WorkspaceType.MicrosoftTeams)) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userMicrosoftTeams = userMicrosoftTeams;
      rule.userMicrosoftTeamsId = userMicrosoftTeams.id!;
      chosen.push({ channelName: "Microsoft Teams", rule: rule });
    }

    if (userMattermost && !notWorking.has(WorkspaceType.Mattermost)) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userMattermost = userMattermost;
      rule.userMattermostId = userMattermost.id!;
      chosen.push({ channelName: "Mattermost", rule: rule });
    }

    /*
     * A custom channel that pages everyone costs the project nothing, and its
     * admin has said everybody is reached through it - which is exactly the
     * responder with no rule of their own. One that does not page everyone
     * is a method people choose, so it is used only through their rules.
     */
    let channelsPagingEveryone: Array<CustomNotificationChannel> = [];

    try {
      channelsPagingEveryone =
        await CustomNotificationChannelService.getChannelsPagingEveryone();
    } catch (err) {
      // A channel list that cannot be read leaves the fallback as it was.
      logger.error(err);
    }

    for (const channel of channelsPagingEveryone) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      channel.isEnabled = true;
      rule.customNotificationChannel = channel;
      rule.customNotificationChannelId = channel.id!;
      chosen.push({ channelName: CUSTOM_CHANNEL_METHOD_LABEL, rule: rule });
    }

    if (chosen.length > 0) {
      return chosen;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: options.projectId,
      select: {
        enableSmsNotifications: true,
        enableCallNotifications: true,
        enableWhatsAppNotifications: true,
        enableTelegramNotifications: true,
      },
      props: {
        isRoot: true,
      },
    });

    let allowUnverifiedAdminPhoneNotifications: boolean = false;

    try {
      allowUnverifiedAdminPhoneNotifications =
        await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications();
    } catch (err) {
      logger.error(err);
    }

    if (project?.enableSmsNotifications) {
      let userSms: UserSMS | null = await UserSmsService.findOneBy({
        query: {
          projectId: options.projectId,
          userId: options.userId,
          isVerified: true,
        },
        select: {
          _id: true,
          phone: true,
          isVerified: true,
          isAddedByAdmin: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!userSms && allowUnverifiedAdminPhoneNotifications) {
        userSms = await UserSmsService.findOneBy({
          query: {
            projectId: options.projectId,
            userId: options.userId,
            isAddedByAdmin: true,
          },
          select: {
            _id: true,
            phone: true,
            isVerified: true,
            isAddedByAdmin: true,
          },
          props: {
            isRoot: true,
          },
        });
      }

      if (userSms) {
        const rule: Model = this.buildUnsavedFallbackRule(options);
        rule.userSms = userSms;
        rule.userSmsId = userSms.id!;

        return [{ channelName: "SMS", rule: rule }];
      }
    }

    if (project?.enableCallNotifications) {
      let userCall: UserCall | null = await UserCallService.findOneBy({
        query: {
          projectId: options.projectId,
          userId: options.userId,
          isVerified: true,
        },
        select: {
          _id: true,
          phone: true,
          isVerified: true,
          isAddedByAdmin: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!userCall && allowUnverifiedAdminPhoneNotifications) {
        userCall = await UserCallService.findOneBy({
          query: {
            projectId: options.projectId,
            userId: options.userId,
            isAddedByAdmin: true,
          },
          select: {
            _id: true,
            phone: true,
            isVerified: true,
            isAddedByAdmin: true,
          },
          props: {
            isRoot: true,
          },
        });
      }

      if (userCall) {
        const rule: Model = this.buildUnsavedFallbackRule(options);
        rule.userCall = userCall;
        rule.userCallId = userCall.id!;

        return [{ channelName: "Call", rule: rule }];
      }
    }

    if (project?.enableWhatsAppNotifications) {
      const userWhatsApp: UserWhatsApp | null =
        await UserWhatsAppService.findOneBy({
          query: {
            projectId: options.projectId,
            userId: options.userId,
            isVerified: true,
          },
          select: {
            _id: true,
            phone: true,
            isVerified: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (userWhatsApp) {
        const rule: Model = this.buildUnsavedFallbackRule(options);
        rule.userWhatsApp = userWhatsApp;
        rule.userWhatsAppId = userWhatsApp.id!;

        return [{ channelName: "WhatsApp", rule: rule }];
      }
    }

    if (project?.enableTelegramNotifications) {
      const userTelegram: UserTelegram | null =
        await UserTelegramService.findOneBy({
          query: {
            projectId: options.projectId,
            userId: options.userId,
            isVerified: true,
          },
          select: {
            _id: true,
            telegramChatId: true,
            telegramUserHandle: true,
            isVerified: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (userTelegram) {
        const rule: Model = this.buildUnsavedFallbackRule(options);
        rule.userTelegram = userTelegram;
        rule.userTelegramId = userTelegram.id!;

        return [{ channelName: "Telegram", rule: rule }];
      }
    }

    /*
     * A webhook costs the project nothing and has no verification concept at
     * all (UserWebhook has no isVerified column), so its presence is the whole
     * test, and there is no project flag to consult.
     */
    const userWebhook: UserWebhook | null = await UserWebhookService.findOneBy({
      query: {
        projectId: options.projectId,
        userId: options.userId,
      },
      select: {
        _id: true,
        webhookUrl: true,
        name: true,
        secret: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (userWebhook) {
      const rule: Model = this.buildUnsavedFallbackRule(options);
      rule.userWebhook = userWebhook;
      rule.userWebhookId = userWebhook.id!;

      return [{ channelName: "Webhook", rule: rule }];
    }

    return chosen;
  }

  /*
   * A UserNotificationRule that exists only for the length of one delivery.
   *
   * It is never saved: the user did not ask for this rule, and persisting it
   * would silently rewrite their configuration behind their back. The method
   * relation is populated as a loaded entity rather than just its FK because
   * deliverNotificationForRule reads the relation (userEmail.email,
   * userEmail.isVerified) and never dereferences the id.
   */
  private buildUnsavedFallbackRule(options: FallbackRecipient): Model {
    const rule: Model = new Model();
    rule.projectId = options.projectId;
    rule.userId = options.userId;
    rule.ruleType = options.ruleType;
    rule.notifyAfterMinutes = 0;

    return rule;
  }

  /*
   * The call of a page about an alert: who calls, what happened, how bad and
   * which one, the prompt, then the title (Utils/Call/OnCallPageCall).
   */
  @CaptureSpan()
  public async generateCallTemplateForAlertCreated(
    to: Phone,
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (#11066); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<CallRequest> {
    return this.buildOnCallPageCallRequest(
      to,
      {
        record: {
          noun: "alert",
          number: this.getRecordNumberText(
            alert.alertNumberWithPrefix,
            alert.alertNumber,
          ),
          severityName: alert.alertSeverity?.name,
          title: alert.title,
          ...(await this.getCallMessageRecordValues({
            messageTemplate: alert.project?.callMessageTemplate,
            stateName: alert.currentAlertState?.name,
            description: alert.description,
            readResourceNames: async (): Promise<Array<string>> => {
              return LinkedAffectedResources.getNames({
                resources: await LinkedAffectedResources.readForAlert({
                  service: AlertService,
                  projectId: alert.projectId!,
                  alertId: alert.id!,
                }),
                seriesSummary: SeriesLabelDisplay.buildInlineSummary(
                  alert.seriesLabels,
                ),
              });
            },
          })),
        },
        projectName: alert.project?.name,
        messageTemplate: alert.project?.callMessageTemplate,
        pageAgain: pageAgain,
        personPage: personPage,
        isObserverPage: isObserverPage,
        responseUrl: await OnCallPageLinks.getCallResponseUrl(
          userOnCallLogTimelineId,
        ),
      },
      translator,
    );
  }

  // The call of a page about an incident, as an alert's (generateCallTemplateForAlertCreated).
  @CaptureSpan()
  public async generateCallTemplateForIncidentCreated(
    to: Phone,
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (#11066); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<CallRequest> {
    return this.buildOnCallPageCallRequest(
      to,
      {
        record: {
          noun: "incident",
          number: this.getRecordNumberText(
            incident.incidentNumberWithPrefix,
            incident.incidentNumber,
          ),
          severityName: incident.incidentSeverity?.name,
          title: incident.title,
          ...(await this.getCallMessageRecordValues({
            messageTemplate: incident.project?.callMessageTemplate,
            stateName: incident.currentIncidentState?.name,
            description: incident.description,
            readResourceNames: async (): Promise<Array<string>> => {
              return LinkedAffectedResources.getNames({
                resources: await LinkedAffectedResources.readForIncident({
                  service: IncidentService,
                  projectId: incident.projectId!,
                  incidentId: incident.id!,
                }),
              });
            },
          })),
        },
        projectName: incident.project?.name,
        messageTemplate: incident.project?.callMessageTemplate,
        pageAgain: pageAgain,
        personPage: personPage,
        isObserverPage: isObserverPage,
        responseUrl: await OnCallPageLinks.getCallResponseUrl(
          userOnCallLogTimelineId,
        ),
      },
      translator,
    );
  }

  // The call of a page about an alert episode, as an alert's (generateCallTemplateForAlertCreated).
  @CaptureSpan()
  public async generateCallTemplateForAlertEpisodeCreated(
    to: Phone,
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
    // The language of the person it pages (#11066); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<CallRequest> {
    return this.buildOnCallPageCallRequest(
      to,
      {
        record: {
          noun: "alert episode",
          number: this.getRecordNumberText(
            alertEpisode.episodeNumberWithPrefix,
            alertEpisode.episodeNumber,
          ),
          severityName: alertEpisode.alertSeverity?.name,
          title: alertEpisode.title,
          ...(await this.getCallMessageRecordValues({
            messageTemplate: alertEpisode.project?.callMessageTemplate,
            stateName: alertEpisode.currentAlertState?.name,
            description: alertEpisode.description,
            readResourceNames: async (): Promise<Array<string>> => {
              return LinkedAffectedResources.getNames({
                resources: await LinkedAffectedResources.readForAlerts({
                  service: AlertService,
                  projectId: alertEpisode.projectId!,
                  alertIds: await this.getAlertEpisodeMemberIds(
                    alertEpisode.id!,
                  ),
                }),
              });
            },
          })),
        },
        projectName: alertEpisode.project?.name,
        messageTemplate: alertEpisode.project?.callMessageTemplate,
        pageAgain: pageAgain,
        personPage: personPage,
        isObserverPage: isObserverPage,
        responseUrl: await OnCallPageLinks.getCallResponseUrl(
          userOnCallLogTimelineId,
        ),
      },
      translator,
    );
  }

  // The call of a page about an incident episode, as an alert's (generateCallTemplateForAlertCreated).
  @CaptureSpan()
  public async generateCallTemplateForIncidentEpisodeCreated(
    to: Phone,
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
    // The language of the person it pages (#11066); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<CallRequest> {
    return this.buildOnCallPageCallRequest(
      to,
      {
        record: {
          noun: "incident episode",
          number: this.getRecordNumberText(
            incidentEpisode.episodeNumberWithPrefix,
            incidentEpisode.episodeNumber,
          ),
          severityName: incidentEpisode.incidentSeverity?.name,
          title: incidentEpisode.title,
          ...(await this.getCallMessageRecordValues({
            messageTemplate: incidentEpisode.project?.callMessageTemplate,
            stateName: incidentEpisode.currentIncidentState?.name,
            description: incidentEpisode.description,
            readResourceNames: async (): Promise<Array<string>> => {
              return LinkedAffectedResources.getNames({
                resources: await LinkedAffectedResources.readForIncidents({
                  service: IncidentService,
                  projectId: incidentEpisode.projectId!,
                  incidentIds: await this.getIncidentEpisodeMemberIds(
                    incidentEpisode.id!,
                  ),
                }),
              });
            },
          })),
        },
        projectName: incidentEpisode.project?.name,
        messageTemplate: incidentEpisode.project?.callMessageTemplate,
        pageAgain: pageAgain,
        personPage: personPage,
        isObserverPage: isObserverPage,
        responseUrl: await OnCallPageLinks.getCallResponseUrl(
          userOnCallLogTimelineId,
        ),
      },
      translator,
    );
  }

  /*
   * What only a project's call message says of a page's record (#12547,
   * Utils/Call/OnCallPageCallMessage): its state, its description - its
   * Markdown made words - and the names of the resources it affects, as its
   * Affected Resources card lists them. Each is read only when the
   * project's message says it, so a project with no message, as every
   * project starts, reads nothing more for its calls. A read that fails
   * leaves its value out - the message skips the sentence that names it -
   * rather than the call: a page is never lost to its message.
   */
  private async getCallMessageRecordValues(data: {
    messageTemplate: string | null | undefined;
    stateName: string | null | undefined;
    description: string | null | undefined;
    readResourceNames: () => Promise<Array<string>>;
  }): Promise<
    Pick<
      OnCallPageCallRecord,
      "stateName" | "description" | "resourcesAffected"
    >
  > {
    const template: string | null = toStoredCallMessageTemplate(
      data.messageTemplate,
    );

    if (!template) {
      return {};
    }

    const values: Pick<
      OnCallPageCallRecord,
      "stateName" | "description" | "resourcesAffected"
    > = {
      stateName: data.stateName,
    };

    if (callMessageUsesVariable(template, CallMessageVariable.Description)) {
      values.description = Markdown.convertToPlainText(data.description || "");
    }

    if (
      callMessageUsesVariable(template, CallMessageVariable.ResourcesAffected)
    ) {
      try {
        values.resourcesAffected = (await data.readResourceNames()).join(", ");
      } catch (err) {
        logger.error(
          "The resources affected could not be read for a page's call message; the call says the rest of it.",
        );
        logger.error(err);
      }
    }

    return values;
  }

  // The alerts an alert episode holds, for what its call message names.
  private async getAlertEpisodeMemberIds(
    alertEpisodeId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const members: Array<AlertEpisodeMember> =
      await AlertEpisodeMemberService.findBy({
        query: {
          alertEpisodeId: alertEpisodeId,
        },
        select: {
          alertId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    return members
      .map((member: AlertEpisodeMember): ObjectID | undefined => {
        return member.alertId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return id !== undefined;
      });
  }

  // The incidents an incident episode holds, for what its call message names.
  private async getIncidentEpisodeMemberIds(
    incidentEpisodeId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const members: Array<IncidentEpisodeMember> =
      await IncidentEpisodeMemberService.findBy({
        query: {
          incidentEpisodeId: incidentEpisodeId,
        },
        select: {
          incidentId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    return members
      .map((member: IncidentEpisodeMember): ObjectID | undefined => {
        return member.incidentId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return id !== undefined;
      });
  }

  /*
   * A page's call (Utils/Call/OnCallPageCall): in English, as every call
   * has - and, for a person who reads another language, in theirs too
   * (#11066, CallRequest's inLanguage; Utils/Call/CallInLanguage). Through
   * Twilio the Notification service speaks that one by a voice of the
   * language when the account the call goes out on chose a voice, English
   * otherwise, so one language's words are never read by another
   * language's voice; Persian, which no Twilio voice speaks, is said in
   * English there. A call and SMS gateway is handed both, Persian too, and
   * picks its own voice (#11459).
   */
  private buildOnCallPageCallRequest(
    to: Phone,
    input: OnCallPageCallInput,
    translator: Translator,
  ): CallRequest {
    const callRequest: CallRequest = {
      to: to,
      data: buildOnCallPageCallData(input),
    };

    const inLanguage: CallInLanguage | undefined = getCallInLanguage(
      translator.language,
      (callTranslator: Translator): CallRequest["data"] => {
        return buildOnCallPageCallData(input, callTranslator);
      },
    );

    if (inLanguage) {
      callRequest.inLanguage = inLanguage;
    }

    return callRequest;
  }

  @CaptureSpan()
  public async generateSmsTemplateForAlertCreated(
    to: Phone,
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<SMS> {
    return {
      to,
      message: this.buildOnCallPageSmsText({
        isPageAgain: Boolean(pageAgain),
        isObserverPage: Boolean(isObserverPage),
        lead: personPage
          ? isObserverPage
            ? getOnCallObserverPageLead(personPage, translator)
            : getOnCallPersonPageLead(personPage, translator)
          : undefined,
        isPolicyLead:
          !isObserverPage && isOnCallPolicyStartedByHandNotice(personPage),
        kind: OnCallPageSmsKind.Alert,
        severityName: getOnCallPageStateName(
          translator,
          StateListType.AlertSeverity,
          alert.alertSeverity?.name,
        ),
        number: this.getRecordNumberText(
          alert.alertNumberWithPrefix,
          alert.alertNumber,
        ),
        projectName: alert.project?.name,
        title: alert.title,
        link: await this.buildOnCallAcknowledgeShortUrl(
          userOnCallLogTimelineId,
        ),
        translator: translator,
      }),
    };
  }

  @CaptureSpan()
  public async generateSmsTemplateForIncidentCreated(
    to: Phone,
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<SMS> {
    return {
      to,
      message: this.buildOnCallPageSmsText({
        isPageAgain: Boolean(pageAgain),
        isObserverPage: Boolean(isObserverPage),
        lead: personPage
          ? isObserverPage
            ? getOnCallObserverPageLead(personPage, translator)
            : getOnCallPersonPageLead(personPage, translator)
          : undefined,
        isPolicyLead:
          !isObserverPage && isOnCallPolicyStartedByHandNotice(personPage),
        kind: OnCallPageSmsKind.Incident,
        severityName: getOnCallPageStateName(
          translator,
          StateListType.IncidentSeverity,
          incident.incidentSeverity?.name,
        ),
        number: this.getRecordNumberText(
          incident.incidentNumberWithPrefix,
          incident.incidentNumber,
        ),
        projectName: incident.project?.name,
        title: incident.title,
        link: await this.buildOnCallAcknowledgeShortUrl(
          userOnCallLogTimelineId,
        ),
        translator: translator,
      }),
    };
  }

  @CaptureSpan()
  public async generateSmsTemplateForAlertEpisodeCreated(
    to: Phone,
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<SMS> {
    return {
      to,
      message: this.buildOnCallPageSmsText({
        isPageAgain: Boolean(pageAgain),
        isObserverPage: Boolean(isObserverPage),
        lead: personPage
          ? isObserverPage
            ? getOnCallObserverPageLead(personPage, translator)
            : getOnCallPersonPageLead(personPage, translator)
          : undefined,
        isPolicyLead:
          !isObserverPage && isOnCallPolicyStartedByHandNotice(personPage),
        kind: OnCallPageSmsKind.AlertEpisode,
        severityName: getOnCallPageStateName(
          translator,
          StateListType.AlertSeverity,
          alertEpisode.alertSeverity?.name,
        ),
        number: this.getRecordNumberText(
          alertEpisode.episodeNumberWithPrefix,
          alertEpisode.episodeNumber,
        ),
        projectName: alertEpisode.project?.name,
        title: alertEpisode.title,
        link: await this.buildOnCallAcknowledgeShortUrl(
          userOnCallLogTimelineId,
        ),
        translator: translator,
      }),
    };
  }

  @CaptureSpan()
  public async generateSmsTemplateForIncidentEpisodeCreated(
    to: Phone,
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<SMS> {
    return {
      to,
      message: this.buildOnCallPageSmsText({
        isPageAgain: Boolean(pageAgain),
        isObserverPage: Boolean(isObserverPage),
        lead: personPage
          ? isObserverPage
            ? getOnCallObserverPageLead(personPage, translator)
            : getOnCallPersonPageLead(personPage, translator)
          : undefined,
        isPolicyLead:
          !isObserverPage && isOnCallPolicyStartedByHandNotice(personPage),
        kind: OnCallPageSmsKind.IncidentEpisode,
        severityName: getOnCallPageStateName(
          translator,
          StateListType.IncidentSeverity,
          incidentEpisode.incidentSeverity?.name,
        ),
        number: this.getRecordNumberText(
          incidentEpisode.episodeNumberWithPrefix,
          incidentEpisode.episodeNumber,
        ),
        projectName: incidentEpisode.project?.name,
        title: incidentEpisode.title,
        link: await this.buildOnCallAcknowledgeShortUrl(
          userOnCallLogTimelineId,
        ),
        translator: translator,
      }),
    };
  }

  /*
   * A page's text message: who sends it, the severity and what happened,
   * its number, the project, the title and the one link - fitted to one
   * 160-character part wherever it can be (Utils/Sms/OnCallPageSms says
   * how, and what gives way first).
   *
   * It is written with OneUptime as the sender, as every SMS is: the
   * Notification service puts the installation's own name in place of
   * OneUptime when it goes by one (ProductBrandingText.brandText), once, on
   * the whole text. The text is fitted as it will be sent, after that
   * renaming, so a longer name never pushes it into a second part.
   */
  private buildOnCallPageSmsText(data: {
    kind: OnCallPageSmsKind;
    severityName: string | undefined;
    number: string | undefined;
    projectName: string | undefined;
    title: string | undefined;
    link: URL;
    // A page again: the text says the record is still not resolved.
    isPageAgain: boolean;
    // A person's page: who paged whom, after the product.
    lead?: string | undefined;
    /*
     * The lead says a person started an on-call policy
     * (OnCallPolicyStartedByHand): "... started Database escalation for".
     */
    isPolicyLead?: boolean | undefined;
    // An observer's page (OnCallObserverPage): for their information.
    isObserverPage?: boolean | undefined;
    // The language of the person it pages; English without one.
    translator?: Translator | undefined;
  }): string {
    return buildOnCallPageSms({
      kind: data.kind,
      isPageAgain: data.isPageAgain,
      lead: data.lead,
      isPolicyLead: data.isPolicyLead === true,
      isObserverPage: data.isObserverPage === true,
      productName: ONEUPTIME_PRODUCT_NAME,
      severityName: data.severityName,
      number: data.number,
      projectName: data.projectName,
      title: data.title,
      link: data.link.toString(),
      sentAs: (text: string): string => {
        return ProductBrandingText.brandText(text);
      },
      language: this.getOnCallPageSmsLanguage(data.translator),
    }).text;
  }

  /*
   * The words of a page's text message in its person's language
   * (OnCallPageWords), or none for English: the text then reads exactly as
   * it always has.
   */
  private getOnCallPageSmsLanguage(
    translator: Translator | undefined,
  ): OnCallPageSmsLanguage | undefined {
    if (!translator || translator.language === DEFAULT_READER_LANGUAGE) {
      return undefined;
    }

    const words: OnCallPageSmsWords = getOnCallPageSmsWords(translator);

    return {
      describeRecord: (record: {
        kind: OnCallPageSmsKind;
        number: string;
        severityName: string;
      }): string => {
        return words.record({
          kind: ON_CALL_PAGE_KIND_OF_SMS_KIND[record.kind],
          number: record.number,
          severityName: record.severityName,
        });
      },
      head: words.head,
      action: words.action,
      observerLead: getOnCallObserverPageSmsLead(translator),
      observerAction: getOnCallObserverPageSmsAction(translator),
    };
  }

  // INC-42 with the project's prefix, #42 without one, none without a number.
  private getRecordNumberText(
    numberWithPrefix: string | null | undefined,
    number: number | null | undefined,
  ): string | undefined {
    if (numberWithPrefix) {
      return numberWithPrefix;
    }

    return number !== undefined && number !== null ? `#${number}` : undefined;
  }

  /*
   * The short link of a page's acknowledge page. It carries the page's
   * token (OnCallPageLinks), which the page's Acknowledge sends on
   * (OnCallAcknowledgeLink), and with which it offers "Can't take it?
   * Escalate" beside Acknowledge: a text, a WhatsApp message and a
   * Telegram or chat message lead there.
   */
  private async buildOnCallAcknowledgeShortUrl(
    userOnCallLogTimelineId: ObjectID,
  ): Promise<URL> {
    const shortUrl: ShortLink = await ShortLinkService.saveShortLinkFor(
      await OnCallPageLinks.getAcknowledgePageUrl(userOnCallLogTimelineId),
    );
    return await ShortLinkService.getShortenedUrl(shortUrl);
  }

  // The short link of a page's "Can't take it? Escalate" page.
  private async buildOnCallPassOnShortUrl(
    userOnCallLogTimelineId: ObjectID,
  ): Promise<URL> {
    const shortUrl: ShortLink = await ShortLinkService.saveShortLinkFor(
      await OnCallPageLinks.getPassOnPageUrl(userOnCallLogTimelineId),
    );
    return await ShortLinkService.getShortenedUrl(shortUrl);
  }

  /*
   * THE RUN A PAGE IS PART OF, as its messages read it: whether it pages
   * again, and the policy's timeout (readPageAgainNotice); who paged, and
   * why (readPersonPageNotice); whether it pages observers (isObserverRun).
   * One read for the three, where each read it for itself, and once for a
   * pass that shares its reads (SharedReads): a delivery, and everybody one
   * level pages, each of their rules (#12333) - the same read the level
   * merges its pages by as it starts (OnCallRunOfAPage). A read that fails
   * is not kept: each reader's own fallback stands, and the next reads
   * again.
   */
  private async readRunOfAPage(
    executionLogId: ObjectID,
  ): Promise<OnCallDutyPolicyExecutionLog | null> {
    return await OnCallRunOfAPage.read(executionLogId);
  }

  /*
   * THE RECORD A PAGE IS ABOUT, as its messages read it - and its severity,
   * which picks the person's rules (UserOnCallLogService.onCreateSuccess):
   * read once for a pass that shares its reads (SharedReads), the delivery
   * of everybody one level pages, where each person's start and each of
   * their rules read it (#12333).
   */
  public async readIncidentOfAPage(
    incidentId: ObjectID,
  ): Promise<Incident | null> {
    return await SharedReads.once(
      `UserNotificationRuleService:incidentOfAPage:${incidentId.toString()}`,
      (): Promise<Incident | null> => {
        return IncidentService.findOneById({
          id: incidentId,
          props: {
            isRoot: true,
          },
          select: INCIDENT_OF_A_PAGE_SELECT,
        });
      },
    );
  }

  public async readAlertOfAPage(alertId: ObjectID): Promise<Alert | null> {
    return await SharedReads.once(
      `UserNotificationRuleService:alertOfAPage:${alertId.toString()}`,
      (): Promise<Alert | null> => {
        return AlertService.findOneById({
          id: alertId,
          props: {
            isRoot: true,
          },
          select: ALERT_OF_A_PAGE_SELECT,
        });
      },
    );
  }

  public async readAlertEpisodeOfAPage(
    alertEpisodeId: ObjectID,
  ): Promise<AlertEpisode | null> {
    return await SharedReads.once(
      `UserNotificationRuleService:alertEpisodeOfAPage:${alertEpisodeId.toString()}`,
      (): Promise<AlertEpisode | null> => {
        return AlertEpisodeService.findOneById({
          id: alertEpisodeId,
          props: {
            isRoot: true,
          },
          select: ALERT_EPISODE_OF_A_PAGE_SELECT,
        });
      },
    );
  }

  public async readIncidentEpisodeOfAPage(
    incidentEpisodeId: ObjectID,
  ): Promise<IncidentEpisode | null> {
    return await SharedReads.once(
      `UserNotificationRuleService:incidentEpisodeOfAPage:${incidentEpisodeId.toString()}`,
      (): Promise<IncidentEpisode | null> => {
        return IncidentEpisodeService.findOneById({
          id: incidentEpisodeId,
          props: {
            isRoot: true,
          },
          select: INCIDENT_EPISODE_OF_A_PAGE_SELECT,
        });
      },
    );
  }

  /*
   * The project's default Twilio config for SMS, and its default for calls
   * (ProjectCallSMSConfigService.getProjectDefaultTwilioConfig), each read
   * once for a pass that shares its reads (#12333). One for each kind of
   * message, so a text never goes through the config read for calls.
   */
  private async readProjectTwilioConfigForSms(
    projectId: ObjectID | undefined,
  ): Promise<TwilioConfig | undefined> {
    return await SharedReads.once(
      `UserNotificationRuleService:projectTwilioConfig:${projectId?.toString() || ""}:${TwilioMessageKind.SMS}`,
      async (): Promise<TwilioConfig | undefined> => {
        const projectTwilioConfigForSms: TwilioConfig | undefined =
          await ProjectCallSMSConfigService.getProjectDefaultTwilioConfig(
            projectId,
            TwilioMessageKind.SMS,
          );

        return projectTwilioConfigForSms;
      },
    );
  }

  private async readProjectTwilioConfigForCalls(
    projectId: ObjectID | undefined,
  ): Promise<TwilioConfig | undefined> {
    return await SharedReads.once(
      `UserNotificationRuleService:projectTwilioConfig:${projectId?.toString() || ""}:${TwilioMessageKind.Call}`,
      async (): Promise<TwilioConfig | undefined> => {
        const projectTwilioConfigForCalls: TwilioConfig | undefined =
          await ProjectCallSMSConfigService.getProjectDefaultTwilioConfig(
            projectId,
            TwilioMessageKind.Call,
          );

        return projectTwilioConfigForCalls;
      },
    );
  }

  /*
   * Whether a delivery is part of a page again (OnCallAcknowledgementTimeout),
   * with the policy's timeout: its messages then say the record is still not
   * resolved so long after it was acknowledged, where a first page's say it
   * was just created. Best effort: a run that cannot be read is worded as a
   * first page, and the page still goes out.
   */
  private async readPageAgainNotice(
    options: ExecuteNotificationRuleOptions,
  ): Promise<OnCallPageAgainNotice | undefined> {
    if (!options.onCallPolicyExecutionLogId) {
      return undefined;
    }

    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await this.readRunOfAPage(options.onCallPolicyExecutionLogId);

      if (!run || !isOnCallPageAgainRun(run)) {
        return undefined;
      }

      const minutes: number | null = getOnCallAcknowledgementTimeoutInMinutes(
        run.onCallDutyPolicy,
      );

      return {
        pageAgainNumber: Number(run.pageAgainNumber),
        ...(minutes !== null ? { minutes: minutes } : {}),
      };
    } catch (err) {
      logger.debug(
        `Could not read whether on-call execution log ${options.onCallPolicyExecutionLogId.toString()} pages again; worded as a first page.`,
      );
      logger.debug(err as Error);
      return undefined;
    }
  }

  /*
   * A page's headline in a chat or Telegram message: "New incident assigned
   * to you", or a page again's "Incident still not resolved".
   */
  private getPageHeadline(
    kind: OnCallPageKind,
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A person's page: who paged whom (OnCallPersonPage).
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): the kind of record it is about.
    observerKind?: OnCallObserverPageRecordKind | undefined,
    // The language of the person it pages (OnCallPageWords).
    translator: Translator = getEnglishPageTranslator(),
  ): string {
    if (pageAgain) {
      return getOnCallPageAgainHeadline(kind, translator);
    }

    if (observerKind) {
      return getOnCallObserverPageLead(personPage, translator);
    }

    return personPage
      ? getOnCallPersonPageLead(personPage, translator)
      : getOnCallPageChatHeadline(translator, kind);
  }

  // Why the person gets a page's chat or Telegram message.
  private getPageWhyLine(
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A person's page: why this person - a team, a schedule, by name.
    personPage?: OnCallPersonPageNotice | undefined,
    /*
     * An observer's page (OnCallObserverPage): the kind of record it is
     * about. It says they are kept informed, and what answering does.
     */
    observerKind?: OnCallObserverPageRecordKind | undefined,
    // The language of the person it pages (OnCallPageWords).
    translator: Translator = getEnglishPageTranslator(),
  ): string {
    if (pageAgain) {
      return getOnCallPageAgainWhyLine(pageAgain, translator);
    }

    if (observerKind) {
      const notice: string = getOnCallObserverPageNotice(
        observerKind,
        translator,
      );

      // Two sentences, as the language puts one after another.
      return personPage
        ? translator.translateTemplate("{{first}} {{second}}", {
            first: getOnCallPersonPageWhyLine(personPage, translator),
            second: notice,
          })
        : notice;
    }

    return personPage
      ? getOnCallPersonPageWhyLine(personPage, translator)
      : getOnCallPageOnCallWhyLine(translator);
  }

  /*
   * A Telegram message's links to answer the page: acknowledge it, or
   * escalate it - or, for an observer's page (OnCallObserverPage), only say
   * they have seen it: there is nothing to escalate.
   */
  private getTelegramAnswerLines(data: {
    ackUrl: URL;
    passOnUrl: URL;
    isObserverPage: boolean;
    // The language of the person it pages (OnCallPageWords).
    translator: Translator;
  }): Array<string> {
    if (data.isObserverPage) {
      return [
        "",
        `✅ <a href="${this.escapeTelegramHtml(data.ackUrl.toString())}">${this.escapeTelegramHtml(getOnCallObserverPageAcknowledgeLabel(data.translator))}</a>`,
      ];
    }

    return [
      "",
      `✅ <a href="${this.escapeTelegramHtml(data.ackUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageTapToAcknowledge(data.translator))}</a>`,
      "",
      `⬆️ <a href="${this.escapeTelegramHtml(data.passOnUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageCantTakeItEscalate(data.translator))}</a>`,
    ];
  }

  /*
   * Whether a delivery is part of an observer's page (OnCallObserverPage).
   * Best effort: a run that cannot be read is worded as a responder's page,
   * and the page still goes out.
   */
  private async readIsObserverPage(
    options: ExecuteNotificationRuleOptions,
  ): Promise<boolean> {
    return await this.isObserverRun(options.onCallPolicyExecutionLogId);
  }

  // Whether a run pages its people as observers (OnCallObserverPage).
  private async isObserverRun(
    executionLogId: ObjectID | null | undefined,
  ): Promise<boolean> {
    if (!executionLogId) {
      return false;
    }

    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await this.readRunOfAPage(executionLogId);

      return isOnCallObserverPage(run);
    } catch (err) {
      logger.debug(
        `Could not read whether on-call execution log ${executionLogId.toString()} pages observers; worded as a responder's page.`,
      );
      logger.debug(err as Error);
      return false;
    }
  }

  /*
   * A person's page message in a Telegram message, under the record:
   * "💬 “Can you check the database?”", quoted as the person's language
   * quotes, or nothing.
   */
  private getTelegramPersonPageMessage(
    personPage: OnCallPersonPageNotice | undefined,
    // The language of the person it pages (OnCallPageWords).
    translator: Translator = getEnglishPageTranslator(),
  ): Array<string> {
    const quoted: string = personPage
      ? getOnCallPersonPageQuotedMessage(personPage, translator)
      : "";

    return quoted ? ["", `💬 ${this.escapeTelegramHtml(quoted)}`] : [];
  }

  /*
   * WHAT A PAGE A PERSON ASKED FOR SAYS (OnCallPersonPage): who paged - the
   * person who started the page from Slack or Microsoft Teams - the team or
   * schedule this person was paged through, and the message they wrote,
   * read for one delivery.
   *
   * And what an on-call policy a person started by hand says
   * (OnCallPolicyStartedByHand): who started it - in the Dashboard, Slack,
   * Microsoft Teams or Mattermost, or by a page that names the policy - the
   * policy, the level that pages this person, the team or schedule it pages
   * them through, and the page's message.
   *
   * Undefined for every other page - OneUptime's own runs, a workflow's or
   * an API key's, a page again, an observer's page, a test - and when the
   * run cannot be read: the page still goes out, worded as a page OneUptime
   * starts.
   */
  private async readPersonPageNotice(
    options: ExecuteNotificationRuleOptions,
  ): Promise<OnCallPersonPageNotice | undefined> {
    if (!options.onCallPolicyExecutionLogId) {
      return undefined;
    }

    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await this.readRunOfAPage(options.onCallPolicyExecutionLogId);

      if (!run) {
        return undefined;
      }

      const isPersonPage: boolean = isOnCallPersonPage(run);

      if (!isPersonPage && !isOnCallPolicyStartedByHand(run)) {
        return undefined;
      }

      /*
       * A policy started by hand is named: a run whose policy has no name
       * left to read is worded as a page OneUptime starts, rather than as
       * somebody paging this person by name.
       */
      const policyName: string = isPersonPage
        ? ""
        : run.onCallDutyPolicy?.name?.toString().trim() || "";

      if (!isPersonPage && !policyName) {
        return undefined;
      }

      const policyLevel: number | null = policyName
        ? await this.readEscalationRuleLevel(
            options.onCallPolicyEscalationRuleId,
          )
        : null;

      /*
       * Empty for a pager with neither: each message then says "Someone"
       * in its own language (OnCallPersonPage).
       */
      const pagedByName: string =
        run.triggeredByUser?.name?.toString().trim() ||
        run.triggeredByUser?.email?.toString().trim() ||
        "";

      // The team's or the schedule's name: once for a pass, as the run is.
      const teamId: ObjectID | undefined = options.userBelongsToTeamId;
      const teamName: string = teamId
        ? (
            await SharedReads.once(
              `UserNotificationRuleService:teamName:${teamId.toString()}`,
              (): Promise<Team | null> => {
                return TeamService.findOneById({
                  id: teamId,
                  select: {
                    name: true,
                  },
                  props: {
                    isRoot: true,
                  },
                });
              },
            )
          )?.name?.trim() || ""
        : "";

      const scheduleId: ObjectID | undefined = options.onCallScheduleId;
      const scheduleName: string =
        !teamName && scheduleId
          ? (
              await SharedReads.once(
                `UserNotificationRuleService:scheduleName:${scheduleId.toString()}`,
                (): Promise<OnCallDutyPolicySchedule | null> => {
                  return OnCallDutyPolicyScheduleService.findOneById({
                    id: scheduleId,
                    select: {
                      name: true,
                    },
                    props: {
                      isRoot: true,
                    },
                  });
                },
              )
            )?.name?.trim() || ""
          : "";

      return {
        pagedByName: pagedByName,
        ...(teamName ? { teamName: teamName } : {}),
        ...(scheduleName ? { scheduleName: scheduleName } : {}),
        ...(run.pageMessage?.trim() ? { message: run.pageMessage.trim() } : {}),
        ...(policyName ? { policyName: policyName } : {}),
        ...(policyLevel !== null ? { policyLevel: policyLevel } : {}),
      };
    } catch (err) {
      logger.debug(
        `Could not read who paged for on-call execution log ${options.onCallPolicyExecutionLogId.toString()}; worded as a page OneUptime starts.`,
      );
      logger.debug(err as Error);
      return undefined;
    }
  }

  /*
   * The level an escalation rule is of its policy: 1 for its first. Null
   * for none, and when it cannot be read: a policy started by hand's words
   * then name the policy without its level.
   */
  private async readEscalationRuleLevel(
    escalationRuleId: ObjectID | null | undefined,
  ): Promise<number | null> {
    if (!escalationRuleId) {
      return null;
    }

    try {
      // Once for a pass: everybody one level pages is paged by its level.
      const rule: OnCallDutyPolicyEscalationRule | null =
        await SharedReads.once(
          `UserNotificationRuleService:escalationRuleLevel:${escalationRuleId.toString()}`,
          (): Promise<OnCallDutyPolicyEscalationRule | null> => {
            return OnCallDutyPolicyEscalationRuleService.findOneById({
              id: escalationRuleId,
              select: {
                order: true,
              },
              props: {
                isRoot: true,
              },
            });
          },
        );

      const level: number = Number(rule?.order);

      return Number.isInteger(level) && level >= 1 ? level : null;
    } catch (err) {
      logger.debug(
        `Could not read the level of escalation rule ${escalationRuleId.toString()}; the page names its policy only.`,
      );
      logger.debug(err as Error);
      return null;
    }
  }

  /*
   * Telegram's HTML parse_mode supports <b>, <i>, <a>, <code>. <, > and &
   * need escaping in those tags' text content; a value also goes inside an
   * <a href="..."> attribute, so " is escaped as well (Telegram reads &quot;).
   */
  private escapeTelegramHtml(value: string): string {
    return value
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  @CaptureSpan()
  public async generateTelegramBodyForAlertCreated(
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<string> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "alert" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.Alert,
    );

    const alertIdentifier: string =
      alert.alertNumber !== undefined
        ? `${alert.alertNumberWithPrefix || "#" + alert.alertNumber} — ${alert.title || kindLabel}`
        : alert.title || kindLabel;

    const lines: Array<string> = [
      `🚨 <b>${this.escapeTelegramHtml(this.getPageHeadline(OnCallPageKind.Alert, pageAgain, personPage, observerKind, translator))}</b>`,
      "",
      `📋 <b>${this.escapeTelegramHtml(alertIdentifier)}</b>`,
      ...this.getTelegramPersonPageMessage(personPage, translator),
      "",
      `👤 ${this.escapeTelegramHtml(this.getPageWhyLine(pageAgain, personPage, observerKind, translator))}`,
    ];

    if (alert.projectId && alert.id) {
      const dashboardUrl: URL = await AlertService.getAlertLinkInDashboard(
        alert.projectId,
        alert.id,
      );
      lines.push(
        "",
        `🔎 <a href="${this.escapeTelegramHtml(dashboardUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageViewInOneUptime(translator, OnCallPageKind.Alert))}</a>`,
      );
    }

    lines.push(
      ...this.getTelegramAnswerLines({
        ackUrl: ackUrl,
        passOnUrl: passOnUrl,
        isObserverPage: Boolean(isObserverPage),
        translator: translator,
      }),
    );

    return lines.join("\n");
  }

  @CaptureSpan()
  public async generateTelegramBodyForIncidentCreated(
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<string> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "incident" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.Incident,
    );

    const incidentIdentifier: string =
      incident.incidentNumber !== undefined
        ? `${incident.incidentNumberWithPrefix || "#" + incident.incidentNumber} — ${incident.title || kindLabel}`
        : incident.title || kindLabel;

    const lines: Array<string> = [
      `🔥 <b>${this.escapeTelegramHtml(this.getPageHeadline(OnCallPageKind.Incident, pageAgain, personPage, observerKind, translator))}</b>`,
      "",
      `📋 <b>${this.escapeTelegramHtml(incidentIdentifier)}</b>`,
      ...this.getTelegramPersonPageMessage(personPage, translator),
      "",
      `👤 ${this.escapeTelegramHtml(this.getPageWhyLine(pageAgain, personPage, observerKind, translator))}`,
    ];

    if (incident.projectId && incident.id) {
      const dashboardUrl: URL =
        await IncidentService.getIncidentLinkInDashboard(
          incident.projectId,
          incident.id,
        );
      lines.push(
        "",
        `🔎 <a href="${this.escapeTelegramHtml(dashboardUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageViewInOneUptime(translator, OnCallPageKind.Incident))}</a>`,
      );
    }

    lines.push(
      ...this.getTelegramAnswerLines({
        ackUrl: ackUrl,
        passOnUrl: passOnUrl,
        isObserverPage: Boolean(isObserverPage),
        translator: translator,
      }),
    );

    return lines.join("\n");
  }

  @CaptureSpan()
  public async generateTelegramBodyForAlertEpisodeCreated(
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<string> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "alert episode" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.AlertEpisode,
    );

    const episodeIdentifier: string = alertEpisode.episodeNumberWithPrefix
      ? `${alertEpisode.episodeNumberWithPrefix} — ${alertEpisode.title || kindLabel}`
      : alertEpisode.episodeNumber !== undefined
        ? `#${alertEpisode.episodeNumber} — ${alertEpisode.title || kindLabel}`
        : alertEpisode.title || kindLabel;

    const lines: Array<string> = [
      `🔔 <b>${this.escapeTelegramHtml(this.getPageHeadline(OnCallPageKind.AlertEpisode, pageAgain, personPage, observerKind, translator))}</b>`,
      "",
      `📋 <b>${this.escapeTelegramHtml(episodeIdentifier)}</b>`,
      ...this.getTelegramPersonPageMessage(personPage, translator),
      "",
      `👤 ${this.escapeTelegramHtml(this.getPageWhyLine(pageAgain, personPage, observerKind, translator))}`,
    ];

    if (alertEpisode.projectId && alertEpisode.id) {
      const dashboardUrl: URL =
        await AlertEpisodeService.getEpisodeLinkInDashboard(
          alertEpisode.projectId,
          alertEpisode.id,
        );
      lines.push(
        "",
        `🔎 <a href="${this.escapeTelegramHtml(dashboardUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageViewInOneUptime(translator, OnCallPageKind.AlertEpisode))}</a>`,
      );
    }

    lines.push(
      ...this.getTelegramAnswerLines({
        ackUrl: ackUrl,
        passOnUrl: passOnUrl,
        isObserverPage: Boolean(isObserverPage),
        translator: translator,
      }),
    );

    return lines.join("\n");
  }

  @CaptureSpan()
  public async generateTelegramBodyForIncidentEpisodeCreated(
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<string> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "incident episode" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.IncidentEpisode,
    );

    const episodeIdentifier: string = incidentEpisode.episodeNumberWithPrefix
      ? `${incidentEpisode.episodeNumberWithPrefix} — ${incidentEpisode.title || kindLabel}`
      : incidentEpisode.episodeNumber !== undefined
        ? `#${incidentEpisode.episodeNumber} — ${incidentEpisode.title || kindLabel}`
        : incidentEpisode.title || kindLabel;

    const lines: Array<string> = [
      `🔥 <b>${this.escapeTelegramHtml(this.getPageHeadline(OnCallPageKind.IncidentEpisode, pageAgain, personPage, observerKind, translator))}</b>`,
      "",
      `📋 <b>${this.escapeTelegramHtml(episodeIdentifier)}</b>`,
      ...this.getTelegramPersonPageMessage(personPage, translator),
      "",
      `👤 ${this.escapeTelegramHtml(this.getPageWhyLine(pageAgain, personPage, observerKind, translator))}`,
    ];

    if (incidentEpisode.projectId && incidentEpisode.id) {
      const dashboardUrl: URL =
        await IncidentEpisodeService.getEpisodeLinkInDashboard(
          incidentEpisode.projectId,
          incidentEpisode.id,
        );
      lines.push(
        "",
        `🔎 <a href="${this.escapeTelegramHtml(dashboardUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageViewInOneUptime(translator, OnCallPageKind.IncidentEpisode))}</a>`,
      );
    }

    lines.push(
      ...this.getTelegramAnswerLines({
        ackUrl: ackUrl,
        passOnUrl: passOnUrl,
        isObserverPage: Boolean(isObserverPage),
        translator: translator,
      }),
    );

    return lines.join("\n");
  }

  /*
   * ---------------------------------------------------------------------- *
   * Workspace (Slack / Microsoft Teams / Mattermost) direct-message generators.
   *
   * One generator family serves EVERY workspace channel: the blocks are
   * written in standard markdown, which SlackUtil slackifies,
   * MicrosoftTeamsUtil renders into an adaptive card and MattermostUtil posts
   * as it is written. Keep them to the block types every platform implements
   * (markdown / header / divider / buttons) — anything else throws
   * NotImplementedException on Teams.
   * ---------------------------------------------------------------------- *
   */

  private buildWorkspaceMessageBlocks(data: {
    headline: string;
    identifier: string;
    dashboardUrl: URL | null;
    dashboardLinkText: string;
    ackUrl: URL;
    // "Can't take it? Escalate" (OnCallPagePassOn).
    passOnUrl: URL;
    // A page again (OnCallAcknowledgementTimeout): says why it pages again.
    pageAgain?: OnCallPageAgainNotice | undefined;
    // A page a person asked for (OnCallPersonPage): who paged, and why you.
    personPage?: OnCallPersonPageNotice | undefined;
    /*
     * An observer's page (OnCallObserverPage): the kind of record it is
     * about. It says they are kept informed, and its only link says they
     * have seen it.
     */
    observerKind?: OnCallObserverPageRecordKind | undefined;
    // The language of the person it pages (OnCallPageWords).
    translator: Translator;
  }): Array<WorkspaceMessageBlock> {
    const pageAgain: OnCallPageAgainNotice | undefined = data.pageAgain;
    // Quoted as the person's language quotes: „…“, «…», 「…」.
    const personPageMessage: string = data.personPage
      ? getOnCallPersonPageQuotedMessage(data.personPage, data.translator)
      : "";
    const lines: Array<string> = [
      mdText`🚨 **${data.headline}**`.toString(),
      "",
      /*
       * The identifier ends with a title - plain text, which anyone holding
       * an incident form's link may have typed - escaped as MarkdownEscape
       * says a title must be, so it cannot become an image or a link that
       * hides where it goes.
       */
      mdText`📋 **${data.identifier}**`.toString(),
      // What the person who paged wrote: text, as typed.
      ...(personPageMessage
        ? ["", mdText`💬 ${personPageMessage}`.toString()]
        : []),
      "",
      mdText`👤 ${this.getPageWhyLine(
        pageAgain,
        data.personPage,
        data.observerKind,
        data.translator,
      )}`.toString(),
    ];

    if (data.dashboardUrl) {
      lines.push(
        "",
        mdText`🔎 [${data.dashboardLinkText}](${data.dashboardUrl.toString()})`.toString(),
      );
    }

    if (data.observerKind) {
      // Nothing to escalate: only that they have seen it.
      lines.push(
        "",
        mdText`✅ [${getOnCallObserverPageAcknowledgeLabel(data.translator)}](${data.ackUrl.toString()})`.toString(),
      );
    } else {
      lines.push(
        "",
        mdText`✅ [${getOnCallPageAcknowledge(data.translator)}](${data.ackUrl.toString()})`.toString(),
        "",
        mdText`⬆️ [${getOnCallPageCantTakeItEscalate(data.translator)}](${data.passOnUrl.toString()})`.toString(),
      );
    }

    const markdownBlock: WorkspacePayloadMarkdown = {
      _type: "WorkspacePayloadMarkdown",
      text: lines.join("\n"),
    };

    return [markdownBlock];
  }

  @CaptureSpan()
  public async generateWorkspaceMessageBlocksForAlertCreated(
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<Array<WorkspaceMessageBlock>> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "alert" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.Alert,
    );

    const alertIdentifier: string =
      alert.alertNumber !== undefined
        ? `${alert.alertNumberWithPrefix || "#" + alert.alertNumber} — ${alert.title || kindLabel}`
        : alert.title || kindLabel;

    let dashboardUrl: URL | null = null;

    if (alert.projectId && alert.id) {
      dashboardUrl = await AlertService.getAlertLinkInDashboard(
        alert.projectId,
        alert.id,
      );
    }

    return this.buildWorkspaceMessageBlocks({
      headline: this.getPageHeadline(
        OnCallPageKind.Alert,
        pageAgain,
        personPage,
        observerKind,
        translator,
      ),
      observerKind: observerKind,
      pageAgain: pageAgain,
      personPage: personPage,
      identifier: alertIdentifier,
      dashboardUrl: dashboardUrl,
      dashboardLinkText: getOnCallPageViewInOneUptime(
        translator,
        OnCallPageKind.Alert,
      ),
      ackUrl: ackUrl,
      passOnUrl: passOnUrl,
      translator: translator,
    });
  }

  @CaptureSpan()
  public async generateWorkspaceMessageBlocksForIncidentCreated(
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<Array<WorkspaceMessageBlock>> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "incident" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.Incident,
    );

    const incidentIdentifier: string =
      incident.incidentNumber !== undefined
        ? `${incident.incidentNumberWithPrefix || "#" + incident.incidentNumber} — ${incident.title || kindLabel}`
        : incident.title || kindLabel;

    let dashboardUrl: URL | null = null;

    if (incident.projectId && incident.id) {
      dashboardUrl = await IncidentService.getIncidentLinkInDashboard(
        incident.projectId,
        incident.id,
      );
    }

    return this.buildWorkspaceMessageBlocks({
      headline: this.getPageHeadline(
        OnCallPageKind.Incident,
        pageAgain,
        personPage,
        observerKind,
        translator,
      ),
      observerKind: observerKind,
      pageAgain: pageAgain,
      personPage: personPage,
      identifier: incidentIdentifier,
      dashboardUrl: dashboardUrl,
      dashboardLinkText: getOnCallPageViewInOneUptime(
        translator,
        OnCallPageKind.Incident,
      ),
      ackUrl: ackUrl,
      passOnUrl: passOnUrl,
      translator: translator,
    });
  }

  @CaptureSpan()
  public async generateWorkspaceMessageBlocksForAlertEpisodeCreated(
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<Array<WorkspaceMessageBlock>> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "alert episode" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.AlertEpisode,
    );

    const episodeIdentifier: string = alertEpisode.episodeNumberWithPrefix
      ? `${alertEpisode.episodeNumberWithPrefix} — ${alertEpisode.title || kindLabel}`
      : alertEpisode.episodeNumber !== undefined
        ? `#${alertEpisode.episodeNumber} — ${alertEpisode.title || kindLabel}`
        : alertEpisode.title || kindLabel;

    let dashboardUrl: URL | null = null;

    if (alertEpisode.projectId && alertEpisode.id) {
      dashboardUrl = await AlertEpisodeService.getEpisodeLinkInDashboard(
        alertEpisode.projectId,
        alertEpisode.id,
      );
    }

    return this.buildWorkspaceMessageBlocks({
      headline: this.getPageHeadline(
        OnCallPageKind.AlertEpisode,
        pageAgain,
        personPage,
        observerKind,
        translator,
      ),
      observerKind: observerKind,
      pageAgain: pageAgain,
      personPage: personPage,
      identifier: episodeIdentifier,
      dashboardUrl: dashboardUrl,
      dashboardLinkText: getOnCallPageViewInOneUptime(
        translator,
        OnCallPageKind.AlertEpisode,
      ),
      ackUrl: ackUrl,
      passOnUrl: passOnUrl,
      translator: translator,
    });
  }

  @CaptureSpan()
  public async generateWorkspaceMessageBlocksForIncidentEpisodeCreated(
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<Array<WorkspaceMessageBlock>> {
    const observerKind: OnCallObserverPageRecordKind | undefined =
      isObserverPage ? "incident episode" : undefined;
    const ackUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const passOnUrl: URL = await this.buildOnCallPassOnShortUrl(
      userOnCallLogTimelineId,
    );

    const kindLabel: string = getOnCallPageKindLabel(
      translator,
      OnCallPageKind.IncidentEpisode,
    );

    const episodeIdentifier: string = incidentEpisode.episodeNumberWithPrefix
      ? `${incidentEpisode.episodeNumberWithPrefix} — ${incidentEpisode.title || kindLabel}`
      : incidentEpisode.episodeNumber !== undefined
        ? `#${incidentEpisode.episodeNumber} — ${incidentEpisode.title || kindLabel}`
        : incidentEpisode.title || kindLabel;

    let dashboardUrl: URL | null = null;

    if (incidentEpisode.projectId && incidentEpisode.id) {
      dashboardUrl = await IncidentEpisodeService.getEpisodeLinkInDashboard(
        incidentEpisode.projectId,
        incidentEpisode.id,
      );
    }

    return this.buildWorkspaceMessageBlocks({
      headline: this.getPageHeadline(
        OnCallPageKind.IncidentEpisode,
        pageAgain,
        personPage,
        observerKind,
        translator,
      ),
      observerKind: observerKind,
      pageAgain: pageAgain,
      personPage: personPage,
      identifier: episodeIdentifier,
      dashboardUrl: dashboardUrl,
      dashboardLinkText: getOnCallPageViewInOneUptime(
        translator,
        OnCallPageKind.IncidentEpisode,
      ),
      ackUrl: ackUrl,
      passOnUrl: passOnUrl,
      translator: translator,
    });
  }

  @CaptureSpan()
  public async generateWhatsAppTemplateForAlertCreated(
    to: Phone,
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
  ): Promise<WhatsAppMessage> {
    /*
     * The template's wording is fixed (approved by Meta); its acknowledge
     * link opens the page that offers "Can't take it? Escalate" too.
     */
    const acknowledgeUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const alertLinkOnDashboard: string =
      alert.projectId && alert.id
        ? (
            await AlertService.getAlertLinkInDashboard(
              alert.projectId,
              alert.id,
            )
          ).toString()
        : acknowledgeUrl.toString();

    const templateKey: WhatsAppTemplateId = WhatsAppTemplateIds.AlertCreated;
    const templateVariables: Record<string, string> = {
      project_name: alert.project?.name || "OneUptime",
      alert_title: alert.title || "",
      acknowledge_url: acknowledgeUrl.toString(),
      alert_number:
        alert.alertNumber !== undefined ? alert.alertNumber.toString() : "",
      alert_link: alertLinkOnDashboard,
    };

    const body: string = renderWhatsAppTemplate(templateKey, templateVariables);

    return {
      to,
      body,
      templateKey,
      templateVariables,
      templateLanguageCode: WhatsAppTemplateLanguage[templateKey],
    };
  }

  @CaptureSpan()
  public async generateWhatsAppTemplateForIncidentCreated(
    to: Phone,
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
  ): Promise<WhatsAppMessage> {
    /*
     * The template's wording is fixed (approved by Meta); its acknowledge
     * link opens the page that offers "Can't take it? Escalate" too.
     */
    const acknowledgeUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const incidentLinkOnDashboard: string =
      incident.projectId && incident.id
        ? (
            await IncidentService.getIncidentLinkInDashboard(
              incident.projectId,
              incident.id,
            )
          ).toString()
        : acknowledgeUrl.toString();

    const templateKey: WhatsAppTemplateId = WhatsAppTemplateIds.IncidentCreated;
    const templateVariables: Record<string, string> = {
      project_name: incident.project?.name || "OneUptime",
      incident_title: incident.title || "",
      acknowledge_url: acknowledgeUrl.toString(),
      incident_number:
        incident.incidentNumber !== undefined
          ? incident.incidentNumber.toString()
          : "",
      incident_link: incidentLinkOnDashboard,
    };

    const body: string = renderWhatsAppTemplate(templateKey, templateVariables);

    return {
      to,
      body,
      templateKey,
      templateVariables,
      templateLanguageCode: WhatsAppTemplateLanguage[templateKey],
    };
  }

  @CaptureSpan()
  public async generateWhatsAppTemplateForAlertEpisodeCreated(
    to: Phone,
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
  ): Promise<WhatsAppMessage> {
    /*
     * The template's wording is fixed (approved by Meta); its acknowledge
     * link opens the page that offers "Can't take it? Escalate" too.
     */
    const acknowledgeUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const episodeLinkOnDashboard: string =
      alertEpisode.projectId && alertEpisode.id
        ? (
            await AlertEpisodeService.getEpisodeLinkInDashboard(
              alertEpisode.projectId,
              alertEpisode.id,
            )
          ).toString()
        : acknowledgeUrl.toString();

    const templateKey: WhatsAppTemplateId =
      WhatsAppTemplateIds.AlertEpisodeCreated;
    const templateVariables: Record<string, string> = {
      project_name: alertEpisode.project?.name || "OneUptime",
      episode_title: alertEpisode.title || "",
      acknowledge_url: acknowledgeUrl.toString(),
      episode_number:
        alertEpisode.episodeNumberWithPrefix ||
        (alertEpisode.episodeNumber !== undefined
          ? alertEpisode.episodeNumber.toString()
          : ""),
      episode_link: episodeLinkOnDashboard,
    };

    const body: string = renderWhatsAppTemplate(templateKey, templateVariables);

    return {
      to,
      body,
      templateKey,
      templateVariables,
      templateLanguageCode: WhatsAppTemplateLanguage[templateKey],
    };
  }

  @CaptureSpan()
  public async generateWhatsAppTemplateForIncidentEpisodeCreated(
    to: Phone,
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
  ): Promise<WhatsAppMessage> {
    const acknowledgeUrl: URL = await this.buildOnCallAcknowledgeShortUrl(
      userOnCallLogTimelineId,
    );

    const episodeLinkOnDashboard: string =
      incidentEpisode.projectId && incidentEpisode.id
        ? (
            await IncidentEpisodeService.getEpisodeLinkInDashboard(
              incidentEpisode.projectId,
              incidentEpisode.id,
            )
          ).toString()
        : acknowledgeUrl.toString();

    const templateKey: WhatsAppTemplateId =
      WhatsAppTemplateIds.IncidentEpisodeCreated;
    const templateVariables: Record<string, string> = {
      project_name: incidentEpisode.project?.name || "OneUptime",
      episode_title: incidentEpisode.title || "",
      acknowledge_url: acknowledgeUrl.toString(),
      episode_number:
        incidentEpisode.episodeNumberWithPrefix ||
        (incidentEpisode.episodeNumber !== undefined
          ? incidentEpisode.episodeNumber.toString()
          : ""),
      episode_link: episodeLinkOnDashboard,
    };

    const body: string = renderWhatsAppTemplate(templateKey, templateVariables);

    return {
      to,
      body,
      templateKey,
      templateVariables,
      templateLanguageCode: WhatsAppTemplateLanguage[templateKey],
    };
  }

  /*
   * A person's page in an email (OnCallPersonPage): the line it opens with -
   * who paged, about what, and why this person - where a first page says
   * "A new incident has been created", and the message they wrote under it.
   */
  private addPersonPageEmailVars(data: {
    vars: Dictionary<string>;
    recordNoun: string;
    projectName: string;
    notice: OnCallPersonPageNotice;
    // "Incident INC-42": a policy started by hand names the record so.
    recordLabel: string;
    // The language of the person it pages (OnCallPageWords).
    translator: Translator;
  }): void {
    data.vars["personPageInfo"] = getOnCallPersonPageEmailLine({
      recordNoun: data.recordNoun,
      projectName: data.projectName,
      notice: data.notice,
      recordLabel: data.recordLabel,
      translator: data.translator,
    });

    const messageLine: string = getOnCallPersonPageEmailMessageLine(
      data.notice,
      data.translator,
    );

    if (messageLine) {
      data.vars["personPageMessage"] = messageLine;
    }
  }

  @CaptureSpan()
  public async generateEmailTemplateForAlertCreated(
    to: Email,
    alert: Alert,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<EmailMessage> {
    const alertNumber: string =
      alert.alertNumberWithPrefix ||
      (alert.alertNumber ? `#${alert.alertNumber}` : "");

    const vars: Dictionary<string> = {
      alertTitle: alert.title!,
      alertNumber: alertNumber,
      projectName: alert.project!.name!,
      currentState: getOnCallPageStateName(
        translator,
        StateListType.AlertState,
        alert.currentAlertState!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "currentState",
        alert.currentAlertState?.color,
      ),
      alertDescription: await Markdown.convertToHTML(
        alert.description! || "",
        MarkdownContentType.Email,
      ),
      alertSeverity: getOnCallPageStateName(
        translator,
        StateListType.AlertSeverity,
        alert.alertSeverity!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "alertSeverity",
        alert.alertSeverity?.color,
      ),
      /*
       * Every resource the alert's Affected Resources card lists. An SLO
       * burn-rate alert has no monitor, and this used to read "No resources
       * identified" beside a card naming its SLO.
       */
      resourcesAffected: LinkedAffectedResources.getText({
        resources: await LinkedAffectedResources.readForAlert({
          service: AlertService,
          projectId: alert.projectId!,
          alertId: alert.id!,
        }),
        seriesSummary: SeriesLabelDisplay.buildInlineSummary(
          alert.seriesLabels,
        ),
        fallback: getOnCallPageNoResources(translator),
      }),
      rootCause: await Markdown.convertToHTML(
        alert.rootCause ||
          getOnCallPageNoRootCause(translator, OnCallPageKind.Alert),
        MarkdownContentType.Email,
      ),
      alertViewLink: (
        await AlertService.getAlertLinkInDashboard(alert.projectId!, alert.id!)
      ).toString(),
      /*
       * The acknowledge page with the page's token, which its Acknowledge
       * sends on (OnCallAcknowledgeLink): without it, the link cannot
       * acknowledge the page. The address itself, not a short link - it
       * needs nothing written to send, and works as long as the token
       * does, a week.
       */
      acknowledgeAlertLink: (
        await OnCallPageLinks.getAcknowledgePageUrl(userOnCallLogTimelineId)
      ).toString(),
      // "Can't take it? Escalate" (OnCallPagePassOn).
      passOnLink: (
        await OnCallPageLinks.getPassOnPageUrl(userOnCallLogTimelineId)
      ).toString(),
    };

    // A page again opens with why it pages again, not "A new alert has been created".
    if (pageAgain) {
      vars["pageAgainInfo"] = getOnCallPageAgainEmailLine({
        recordNoun: OnCallPageKind.Alert,
        projectName: alert.project?.name || "",
        notice: pageAgain,
        translator: translator,
      });
    }

    // A person's page opens with who paged, and what they wrote.
    if (personPage && !pageAgain) {
      this.addPersonPageEmailVars({
        vars: vars,
        recordNoun: OnCallPageKind.Alert,
        projectName: alert.project?.name || "",
        notice: personPage,
        recordLabel: getOnCallPageRecordLabel(
          translator,
          OnCallPageKind.Alert,
          alertNumber,
        ),
        translator: translator,
      });
    }

    /*
     * An observer's page (OnCallObserverPage) says they are kept informed,
     * asks only whether they have seen it, and offers no escalation.
     */
    if (isObserverPage) {
      vars["observerPageInfo"] = getOnCallObserverPageNotice(
        "alert",
        translator,
      );
      vars["observerPageWhy"] = getOnCallObserverPageEmailWhy(
        "alert",
        translator,
      );
      delete vars["passOnLink"];
    }

    vars["preheader"] = EmailPreheaderUtil.build([
      vars["pageAgainInfo"] || vars["personPageInfo"] || "",
      vars["alertSeverity"],
      vars["currentState"],
      vars["resourcesAffected"],
      Markdown.convertToPlainText(alert.rootCause || ""),
    ]);

    const emailMessage: EmailMessage = {
      toEmail: to!,
      templateType: EmailTemplateType.AcknowledgeAlert,
      vars: vars,
      subject: isObserverPage
        ? getOnCallObserverPageEmailSubject({
            recordLabel: getOnCallPageRecordLabel(
              translator,
              OnCallPageKind.Alert,
              alertNumber,
            ),
            recordTitle: alert.title || "",
            personPage: personPage,
            translator: translator,
          })
        : personPage && !pageAgain
          ? getOnCallPersonPageEmailSubject({
              recordLabel: getOnCallPageRecordLabel(
                translator,
                OnCallPageKind.Alert,
                alertNumber,
              ),
              recordTitle: alert.title || "",
              notice: personPage,
              translator: translator,
            })
          : getOnCallPageEmailSubject(translator, {
              kind: OnCallPageKind.Alert,
              number: alertNumber,
              title: alert.title!,
              isPageAgain: Boolean(pageAgain),
            }),
      isSubjectLiteral: true,
      ...this.getEmailLanguage(translator),
    };

    return emailMessage;
  }

  @CaptureSpan()
  public async generateEmailTemplateForIncidentCreated(
    to: Email,
    incident: Incident,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // A page a person asked for (OnCallPersonPage): says who paged, and why.
    personPage?: OnCallPersonPageNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
  ): Promise<EmailMessage> {
    const incidentNumber: string =
      incident.incidentNumberWithPrefix ||
      (incident.incidentNumber ? `#${incident.incidentNumber}` : "");

    const vars: Dictionary<string> = {
      incidentTitle: incident.title!,
      incidentNumber: incidentNumber,
      projectName: incident.project!.name!,
      currentState: getOnCallPageStateName(
        translator,
        StateListType.IncidentState,
        incident.currentIncidentState!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "currentState",
        incident.currentIncidentState?.color,
      ),
      incidentDescription: await Markdown.convertToHTML(
        incident.description! || "",
        MarkdownContentType.Email,
      ),
      incidentSeverity: getOnCallPageStateName(
        translator,
        StateListType.IncidentSeverity,
        incident.incidentSeverity!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "incidentSeverity",
        incident.incidentSeverity?.color,
      ),
      // Every resource the incident's Affected Resources card lists.
      resourcesAffected: LinkedAffectedResources.getText({
        resources: await LinkedAffectedResources.readForIncident({
          service: IncidentService,
          projectId: incident.projectId!,
          incidentId: incident.id!,
        }),
        fallback: getOnCallPageNoResources(translator),
      }),
      rootCause: await Markdown.convertToHTML(
        incident.rootCause ||
          getOnCallPageNoRootCause(translator, OnCallPageKind.Incident),
        MarkdownContentType.Email,
      ),
      incidentViewLink: (
        await IncidentService.getIncidentLinkInDashboard(
          incident.projectId!,
          incident.id!,
        )
      ).toString(),
      /*
       * The acknowledge page with the page's token, which its Acknowledge
       * sends on (OnCallAcknowledgeLink): without it, the link cannot
       * acknowledge the page. The address itself, not a short link - it
       * needs nothing written to send, and works as long as the token
       * does, a week.
       */
      acknowledgeIncidentLink: (
        await OnCallPageLinks.getAcknowledgePageUrl(userOnCallLogTimelineId)
      ).toString(),
      // "Can't take it? Escalate" (OnCallPagePassOn).
      passOnLink: (
        await OnCallPageLinks.getPassOnPageUrl(userOnCallLogTimelineId)
      ).toString(),
    };

    // A page again opens with why it pages again, not "A new incident has been created".
    if (pageAgain) {
      vars["pageAgainInfo"] = getOnCallPageAgainEmailLine({
        recordNoun: OnCallPageKind.Incident,
        projectName: incident.project?.name || "",
        notice: pageAgain,
        translator: translator,
      });
    }

    // A person's page opens with who paged, and what they wrote.
    if (personPage && !pageAgain) {
      this.addPersonPageEmailVars({
        vars: vars,
        recordNoun: OnCallPageKind.Incident,
        projectName: incident.project?.name || "",
        notice: personPage,
        recordLabel: getOnCallPageRecordLabel(
          translator,
          OnCallPageKind.Incident,
          incidentNumber,
        ),
        translator: translator,
      });
    }

    /*
     * An observer's page (OnCallObserverPage) says they are kept informed,
     * asks only whether they have seen it, and offers no escalation.
     */
    if (isObserverPage) {
      vars["observerPageInfo"] = getOnCallObserverPageNotice(
        "incident",
        translator,
      );
      vars["observerPageWhy"] = getOnCallObserverPageEmailWhy(
        "incident",
        translator,
      );
      delete vars["passOnLink"];
    }

    vars["preheader"] = EmailPreheaderUtil.build([
      vars["pageAgainInfo"] || vars["personPageInfo"] || "",
      vars["incidentSeverity"],
      vars["currentState"],
      vars["resourcesAffected"],
      Markdown.convertToPlainText(incident.rootCause || ""),
    ]);

    const emailMessage: EmailMessage = {
      toEmail: to!,
      templateType: EmailTemplateType.AcknowledgeIncident,
      vars: vars,
      subject: isObserverPage
        ? getOnCallObserverPageEmailSubject({
            recordLabel: getOnCallPageRecordLabel(
              translator,
              OnCallPageKind.Incident,
              incidentNumber,
            ),
            recordTitle: incident.title || "",
            personPage: personPage,
            translator: translator,
          })
        : personPage && !pageAgain
          ? getOnCallPersonPageEmailSubject({
              recordLabel: getOnCallPageRecordLabel(
                translator,
                OnCallPageKind.Incident,
                incidentNumber,
              ),
              recordTitle: incident.title || "",
              notice: personPage,
              translator: translator,
            })
          : getOnCallPageEmailSubject(translator, {
              kind: OnCallPageKind.Incident,
              number: incidentNumber,
              title: incident.title!,
              isPageAgain: Boolean(pageAgain),
            }),
      isSubjectLiteral: true,
      ...this.getEmailLanguage(translator),
    };

    return emailMessage;
  }

  /*
   * The language a page's email is written in, on its envelope: the
   * template's own words follow it (Notification/Utils/EmailLanguage).
   * Nothing for English, so an English email's envelope is as it was.
   */
  private getEmailLanguage(
    translator: Translator,
  ): { language: string } | Record<string, never> {
    return translator.language === DEFAULT_READER_LANGUAGE
      ? {}
      : { language: translator.language };
  }

  @CaptureSpan()
  public async generateEmailTemplateForAlertEpisodeCreated(
    to: Email,
    alertEpisode: AlertEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<EmailMessage> {
    // Fetch alerts that are members of this episode
    const episodeMembers: Array<AlertEpisodeMember> =
      await AlertEpisodeMemberService.findBy({
        query: {
          alertEpisodeId: alertEpisode.id!,
        },
        select: {
          alertId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    // Get the alert IDs
    const alertIds: Array<ObjectID> = episodeMembers
      .map((member: AlertEpisodeMember) => {
        return member.alertId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return id !== undefined;
      });

    // Fetch full alert data with monitors
    const alerts: Array<Alert> =
      alertIds.length > 0
        ? await AlertService.findBy({
            query: {
              _id: QueryHelper.any(alertIds),
            },
            select: {
              _id: true,
              title: true,
              alertNumber: true,
              alertNumberWithPrefix: true,
              monitor: {
                _id: true,
                name: true,
              },
            },
            props: {
              isRoot: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          })
        : [];

    // Every resource any alert in the episode is linked to, each named once.
    const resourcesAffected: string = LinkedAffectedResources.getText({
      resources: await LinkedAffectedResources.readForAlerts({
        service: AlertService,
        projectId: alertEpisode.projectId!,
        alertIds: alertIds,
      }),
      fallback: getOnCallPageNoResources(translator),
    });

    /*
     * The episode's alerts, one row each, with dividers only between rows
     * (EpisodeMemberEmailList). Empty when the episode has none, and the
     * template leaves the section out.
     */
    const alertItems: Array<EpisodeMemberEmailListItem> = [];

    for (const alert of alerts) {
      alertItems.push({
        number:
          alert.alertNumberWithPrefix ||
          (alert.alertNumber ? `#${alert.alertNumber}` : ""),
        title:
          alert.title ||
          getOnCallPageUntitledMember(translator, OnCallPageKind.Alert),
        link: (
          await AlertService.getAlertLinkInDashboard(
            alertEpisode.projectId!,
            alert.id!,
          )
        ).toString(),
        monitorName: alert.monitor?.name || "",
      });
    }

    const alertsListHtml: string = EpisodeMemberEmailList.toHtml(
      alertItems,
      ALERT_NUMBER_BADGE,
      translator,
    );

    const episodeNumber: string =
      alertEpisode.episodeNumberWithPrefix ||
      (alertEpisode.episodeNumber ? `#${alertEpisode.episodeNumber}` : "");

    const vars: Dictionary<string> = {
      alertEpisodeTitle: alertEpisode.title!,
      episodeNumber: episodeNumber,
      projectName: alertEpisode.project!.name!,
      currentState: getOnCallPageStateName(
        translator,
        StateListType.AlertState,
        alertEpisode.currentAlertState!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "currentState",
        alertEpisode.currentAlertState?.color,
      ),
      alertEpisodeDescription: await Markdown.convertToHTML(
        alertEpisode.description! || "",
        MarkdownContentType.Email,
      ),
      alertEpisodeSeverity: getOnCallPageStateName(
        translator,
        StateListType.AlertSeverity,
        alertEpisode.alertSeverity!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "alertEpisodeSeverity",
        alertEpisode.alertSeverity?.color,
      ),
      resourcesAffected: resourcesAffected,
      rootCause: await Markdown.convertToHTML(
        alertEpisode.rootCause ||
          getOnCallPageNoRootCause(translator, OnCallPageKind.AlertEpisode),
        MarkdownContentType.Email,
      ),
      alertsList: alertsListHtml,
      alertsCount: alerts.length.toString(),
      alertEpisodeViewLink: (
        await AlertEpisodeService.getEpisodeLinkInDashboard(
          alertEpisode.projectId!,
          alertEpisode.id!,
        )
      ).toString(),
      /*
       * The acknowledge page with the page's token, which its Acknowledge
       * sends on (OnCallAcknowledgeLink): without it, the link cannot
       * acknowledge the page. The address itself, not a short link - it
       * needs nothing written to send, and works as long as the token
       * does, a week.
       */
      acknowledgeAlertEpisodeLink: (
        await OnCallPageLinks.getAcknowledgePageUrl(userOnCallLogTimelineId)
      ).toString(),
      // "Can't take it? Escalate" (OnCallPagePassOn).
      passOnLink: (
        await OnCallPageLinks.getPassOnPageUrl(userOnCallLogTimelineId)
      ).toString(),
    };

    // A page again opens with why it pages again, not "A new alert episode has been created".
    if (pageAgain) {
      vars["pageAgainInfo"] = getOnCallPageAgainEmailLine({
        recordNoun: OnCallPageKind.AlertEpisode,
        projectName: alertEpisode.project?.name || "",
        notice: pageAgain,
        translator: translator,
      });
    }

    /*
     * A policy a person started by hand opens with who started which
     * policy, why this person, and what they wrote.
     */
    if (personPage && !pageAgain) {
      this.addPersonPageEmailVars({
        vars: vars,
        recordNoun: OnCallPageKind.AlertEpisode,
        projectName: alertEpisode.project?.name || "",
        notice: personPage,
        recordLabel: getOnCallPageRecordLabel(
          translator,
          OnCallPageKind.AlertEpisode,
          episodeNumber,
        ),
        translator: translator,
      });
    }

    /*
     * An observer's page (OnCallObserverPage) says they are kept informed,
     * asks only whether they have seen it, and offers no escalation.
     */
    if (isObserverPage) {
      vars["observerPageInfo"] = getOnCallObserverPageNotice(
        "alert episode",
        translator,
      );
      vars["observerPageWhy"] = getOnCallObserverPageEmailWhy(
        "alert episode",
        translator,
      );
      delete vars["passOnLink"];
    }

    vars["preheader"] = EmailPreheaderUtil.build([
      vars["pageAgainInfo"] || vars["personPageInfo"] || "",
      vars["alertEpisodeSeverity"],
      vars["currentState"],
      vars["resourcesAffected"],
      Markdown.convertToPlainText(alertEpisode.rootCause || ""),
    ]);

    const emailMessage: EmailMessage = {
      toEmail: to!,
      templateType: EmailTemplateType.AcknowledgeAlertEpisode,
      vars: vars,
      subject: isObserverPage
        ? getOnCallObserverPageEmailSubject({
            recordLabel: getOnCallPageRecordLabel(
              translator,
              OnCallPageKind.AlertEpisode,
              episodeNumber,
            ),
            recordTitle: alertEpisode.title || "",
            personPage: personPage,
            translator: translator,
          })
        : personPage && !pageAgain
          ? getOnCallPersonPageEmailSubject({
              recordLabel: getOnCallPageRecordLabel(
                translator,
                OnCallPageKind.AlertEpisode,
                episodeNumber,
              ),
              recordTitle: alertEpisode.title || "",
              notice: personPage,
              translator: translator,
            })
          : getOnCallPageEmailSubject(translator, {
              kind: OnCallPageKind.AlertEpisode,
              number: episodeNumber,
              title: alertEpisode.title!,
              isPageAgain: Boolean(pageAgain),
            }),
      isSubjectLiteral: true,
      ...this.getEmailLanguage(translator),
    };

    return emailMessage;
  }

  @CaptureSpan()
  public async generateEmailTemplateForIncidentEpisodeCreated(
    to: Email,
    incidentEpisode: IncidentEpisode,
    userOnCallLogTimelineId: ObjectID,
    // A page again (OnCallAcknowledgementTimeout): says it is still not resolved.
    pageAgain?: OnCallPageAgainNotice | undefined,
    // An observer's page (OnCallObserverPage): kept informed, nothing to escalate.
    isObserverPage?: boolean | undefined,
    // The language of the person it pages (OnCallPageWords); English without one.
    translator: Translator = getEnglishPageTranslator(),
    /*
     * An on-call policy a person started by hand (OnCallPolicyStartedByHand):
     * says who started which policy, and why you.
     */
    personPage?: OnCallPersonPageNotice | undefined,
  ): Promise<EmailMessage> {
    // Fetch incidents that are members of this episode
    const episodeMembers: Array<IncidentEpisodeMember> =
      await IncidentEpisodeMemberService.findBy({
        query: {
          incidentEpisodeId: incidentEpisode.id!,
        },
        select: {
          incidentId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    // Get the incident IDs
    const incidentIds: Array<ObjectID> = episodeMembers
      .map((member: IncidentEpisodeMember) => {
        return member.incidentId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return id !== undefined;
      });

    // Fetch full incident data with monitors
    const incidents: Array<Incident> =
      incidentIds.length > 0
        ? await IncidentService.findBy({
            query: {
              _id: QueryHelper.any(incidentIds),
            },
            select: {
              _id: true,
              title: true,
              incidentNumber: true,
              incidentNumberWithPrefix: true,
              monitors: {
                _id: true,
                name: true,
              },
            },
            props: {
              isRoot: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          })
        : [];

    // Every resource any incident in the episode is linked to, each named once.
    const resourcesAffected: string = LinkedAffectedResources.getText({
      resources: await LinkedAffectedResources.readForIncidents({
        service: IncidentService,
        projectId: incidentEpisode.projectId!,
        incidentIds: incidentIds,
      }),
      fallback: getOnCallPageNoResources(translator),
    });

    /*
     * The episode's incidents, one row each, with dividers only between
     * rows (EpisodeMemberEmailList). Empty when the episode has none, and
     * the template leaves the section out.
     */
    const incidentItems: Array<EpisodeMemberEmailListItem> = [];

    for (const incident of incidents) {
      incidentItems.push({
        number:
          incident.incidentNumberWithPrefix ||
          (incident.incidentNumber ? `#${incident.incidentNumber}` : ""),
        title:
          incident.title ||
          getOnCallPageUntitledMember(translator, OnCallPageKind.Incident),
        link: (
          await IncidentService.getIncidentLinkInDashboard(
            incidentEpisode.projectId!,
            incident.id!,
          )
        ).toString(),
        monitorName: (incident.monitors || [])
          .map((monitor: Monitor): string => {
            return monitor.name || "";
          })
          .filter((name: string): boolean => {
            return name.length > 0;
          })
          .join(", "),
      });
    }

    const incidentsListHtml: string = EpisodeMemberEmailList.toHtml(
      incidentItems,
      INCIDENT_NUMBER_BADGE,
      translator,
    );

    const episodeNumber: string =
      incidentEpisode.episodeNumberWithPrefix ||
      (incidentEpisode.episodeNumber
        ? `#${incidentEpisode.episodeNumber}`
        : "");

    const vars: Dictionary<string> = {
      incidentEpisodeTitle: incidentEpisode.title!,
      episodeNumber: episodeNumber,
      projectName: incidentEpisode.project!.name!,
      currentState: getOnCallPageStateName(
        translator,
        StateListType.IncidentState,
        incidentEpisode.currentIncidentState!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "currentState",
        incidentEpisode.currentIncidentState?.color,
      ),
      incidentEpisodeDescription: await Markdown.convertToHTML(
        incidentEpisode.description! || "",
        MarkdownContentType.Email,
      ),
      incidentEpisodeSeverity: getOnCallPageStateName(
        translator,
        StateListType.IncidentSeverity,
        incidentEpisode.incidentSeverity!.name!,
      ),
      ...EmailColorUtil.getTemplateVariables(
        "incidentEpisodeSeverity",
        incidentEpisode.incidentSeverity?.color,
      ),
      resourcesAffected: resourcesAffected,
      rootCause: await Markdown.convertToHTML(
        incidentEpisode.rootCause ||
          getOnCallPageNoRootCause(translator, OnCallPageKind.IncidentEpisode),
        MarkdownContentType.Email,
      ),
      incidentsList: incidentsListHtml,
      incidentsCount: incidents.length.toString(),
      incidentEpisodeViewLink: (
        await IncidentEpisodeService.getEpisodeLinkInDashboard(
          incidentEpisode.projectId!,
          incidentEpisode.id!,
        )
      ).toString(),
      /*
       * The acknowledge page with the page's token, which its Acknowledge
       * sends on (OnCallAcknowledgeLink): without it, the link cannot
       * acknowledge the page. The address itself, not a short link - it
       * needs nothing written to send, and works as long as the token
       * does, a week.
       */
      acknowledgeIncidentEpisodeLink: (
        await OnCallPageLinks.getAcknowledgePageUrl(userOnCallLogTimelineId)
      ).toString(),
      // "Can't take it? Escalate" (OnCallPagePassOn).
      passOnLink: (
        await OnCallPageLinks.getPassOnPageUrl(userOnCallLogTimelineId)
      ).toString(),
    };

    // A page again opens with why it pages again, not "A new incident episode has been created".
    if (pageAgain) {
      vars["pageAgainInfo"] = getOnCallPageAgainEmailLine({
        recordNoun: OnCallPageKind.IncidentEpisode,
        projectName: incidentEpisode.project?.name || "",
        notice: pageAgain,
        translator: translator,
      });
    }

    /*
     * A policy a person started by hand opens with who started which
     * policy, why this person, and what they wrote.
     */
    if (personPage && !pageAgain) {
      this.addPersonPageEmailVars({
        vars: vars,
        recordNoun: OnCallPageKind.IncidentEpisode,
        projectName: incidentEpisode.project?.name || "",
        notice: personPage,
        recordLabel: getOnCallPageRecordLabel(
          translator,
          OnCallPageKind.IncidentEpisode,
          episodeNumber,
        ),
        translator: translator,
      });
    }

    /*
     * An observer's page (OnCallObserverPage) says they are kept informed,
     * asks only whether they have seen it, and offers no escalation.
     */
    if (isObserverPage) {
      vars["observerPageInfo"] = getOnCallObserverPageNotice(
        "incident episode",
        translator,
      );
      vars["observerPageWhy"] = getOnCallObserverPageEmailWhy(
        "incident episode",
        translator,
      );
      delete vars["passOnLink"];
    }

    vars["preheader"] = EmailPreheaderUtil.build([
      vars["pageAgainInfo"] || vars["personPageInfo"] || "",
      vars["incidentEpisodeSeverity"],
      vars["currentState"],
      vars["resourcesAffected"],
      Markdown.convertToPlainText(incidentEpisode.rootCause || ""),
    ]);

    const emailMessage: EmailMessage = {
      toEmail: to!,
      templateType: EmailTemplateType.AcknowledgeIncidentEpisode,
      vars: vars,
      subject: isObserverPage
        ? getOnCallObserverPageEmailSubject({
            recordLabel: getOnCallPageRecordLabel(
              translator,
              OnCallPageKind.IncidentEpisode,
              episodeNumber,
            ),
            recordTitle: incidentEpisode.title || "",
            personPage: personPage,
            translator: translator,
          })
        : personPage && !pageAgain
          ? getOnCallPersonPageEmailSubject({
              recordLabel: getOnCallPageRecordLabel(
                translator,
                OnCallPageKind.IncidentEpisode,
                episodeNumber,
              ),
              recordTitle: incidentEpisode.title || "",
              notice: personPage,
              translator: translator,
            })
          : getOnCallPageEmailSubject(translator, {
              kind: OnCallPageKind.IncidentEpisode,
              number: episodeNumber,
              title: incidentEpisode.title!,
              isPageAgain: Boolean(pageAgain),
            }),
      isSubjectLiteral: true,
      ...this.getEmailLanguage(translator),
    };

    return emailMessage;
  }

  @CaptureSpan()
  public async startUserNotificationRulesExecution(
    userId: ObjectID,
    options: UserOnCallLogPageOptions,
  ): Promise<void> {
    // add user notification log.
    const userOnCallLog: UserOnCallLog = this.getNewUserOnCallLog(
      userId,
      options,
    );

    userOnCallLog.status = UserNotificationExecutionStatus.Scheduled;
    userOnCallLog.statusMessage = "Scheduled";

    await UserOnCallLogService.create({
      data: userOnCallLog,
      props: {
        isRoot: true,
      },
    });

    /*
     * The person paged joins the channels of the record paged for whose
     * rules add on-call responders: an incident's, an alert's, or an
     * episode's. A page with no record (a direct page from chat) has none.
     */
    if (
      !options.triggeredByIncidentId &&
      !options.triggeredByAlertId &&
      !options.triggeredByIncidentEpisodeId &&
      !options.triggeredByAlertEpisodeId
    ) {
      return;
    }

    /*
     * Somebody paged as an observer (OnCallObserverPage) is kept informed,
     * not pulled into the response: a rule that adds on-call responders to
     * the record's channel does not add them. A rule that names their team
     * or them still does, as it always has.
     */
    if (await this.isObserverRun(options.onCallPolicyExecutionLogId)) {
      return;
    }

    this.runWorkspaceRulesForOnCallNotification({
      projectId: options.projectId,
      alertId: options.triggeredByAlertId,
      incidentId: options.triggeredByIncidentId,
      incidentEpisodeId: options.triggeredByIncidentEpisodeId,
      alertEpisodeId: options.triggeredByAlertEpisodeId,
      userId: userId,
    }).catch((error: Error) => {
      logger.error(error, {
        projectId: options.projectId?.toString(),
        userId: userId?.toString(),
      } as LogAttributes);
    });

    // A responder's page, as asked above.
    this.giveIncidentRoleOfPolicy(userId, options, {
      isKnownResponderPage: true,
    });
  }

  /*
   * THE ROLE THE PAGING POLICY GIVES THE PEOPLE IT PAGES, on the incident or
   * the incident episode it paged them about (OnCallPolicyIncidentRole):
   * "Payments Primary" lists the person it paged as the incident's Service
   * Owner. Asked once the person's log of the page is written, and never
   * waited for: the page is what matters, and a role that could not be
   * given is logged. Never for somebody paged as an observer, who is kept
   * informed rather than pulled into the response - as the record's
   * channels do not add them either.
   */
  private giveIncidentRoleOfPolicy(
    userId: ObjectID,
    options: UserOnCallLogPageOptions,
    data: {
      // The caller has asked already whether the page is an observer's.
      isKnownResponderPage: boolean;
    },
  ): void {
    const onCallDutyPolicyId: ObjectID | undefined = options.onCallPolicyId;

    if (
      !onCallDutyPolicyId ||
      (!options.triggeredByIncidentId && !options.triggeredByIncidentEpisodeId)
    ) {
      return;
    }

    const give: () => Promise<void> = async (): Promise<void> => {
      if (
        !data.isKnownResponderPage &&
        (await this.isObserverRun(options.onCallPolicyExecutionLogId))
      ) {
        return;
      }

      await OnCallPolicyIncidentRole.giveRoleToPagedPerson({
        projectId: options.projectId,
        onCallDutyPolicyId: onCallDutyPolicyId,
        userId: userId,
        incidentId: options.triggeredByIncidentId,
        incidentEpisodeId: options.triggeredByIncidentEpisodeId,
      });
    };

    give().catch((error: unknown) => {
      logger.error(error, {
        projectId: options.projectId?.toString(),
        userId: userId?.toString(),
        onCallDutyPolicyId: onCallDutyPolicyId.toString(),
      } as LogAttributes);
    });
  }

  /*
   * A PAGE MERGED INTO THE PERSON'S OPEN PAGE FROM ANOTHER POLICY'S RUN
   * (Types/OnCallDutyPolicy/OnCallPageMerge): their log of it, as a page's
   * is written, in status Already Paged, naming the page it stands on. No
   * notification rule runs for it - the page it stands on reaches them for
   * both - and nobody is invited to the record's channels again: that
   * page's start did it. It takes the page over, and pages them itself,
   * only if that page ends without their answer
   * (UserOnCallLog:ExecutePendingExecutions).
   */
  @CaptureSpan()
  public async recordMergedPage(
    userId: ObjectID,
    options: UserOnCallLogPageOptions & {
      // Their open page from another policy's run, this one is merged into.
      mergedIntoUserOnCallLogId: ObjectID;
      // What the page says: who is paging them already.
      statusMessage: string;
    },
  ): Promise<void> {
    const userOnCallLog: UserOnCallLog = this.getNewUserOnCallLog(
      userId,
      options,
    );

    userOnCallLog.status = UserNotificationExecutionStatus.AlreadyPaged;
    userOnCallLog.statusMessage = options.statusMessage;
    userOnCallLog.mergedIntoUserOnCallLogId = options.mergedIntoUserOnCallLogId;

    await UserOnCallLogService.create({
      data: userOnCallLog,
      props: {
        isRoot: true,
      },
    });

    /*
     * The policy reached them too, through the page it stands on: they are
     * given its role, as anybody it pages is - unless it pages observers.
     */
    this.giveIncidentRoleOfPolicy(userId, options, {
      isKnownResponderPage: false,
    });
  }

  // A person's log of a page, with everything it is about filled in.
  private getNewUserOnCallLog(
    userId: ObjectID,
    options: UserOnCallLogPageOptions,
  ): UserOnCallLog {
    const userOnCallLog: UserOnCallLog = new UserOnCallLog();

    userOnCallLog.userId = userId;
    userOnCallLog.projectId = options.projectId;

    if (options.triggeredByIncidentId) {
      userOnCallLog.triggeredByIncidentId = options.triggeredByIncidentId;
    }

    if (options.triggeredByAlertId) {
      userOnCallLog.triggeredByAlertId = options.triggeredByAlertId;
    }

    if (options.triggeredByAlertEpisodeId) {
      userOnCallLog.triggeredByAlertEpisodeId =
        options.triggeredByAlertEpisodeId;
    }

    if (options.triggeredByIncidentEpisodeId) {
      userOnCallLog.triggeredByIncidentEpisodeId =
        options.triggeredByIncidentEpisodeId;
    }

    userOnCallLog.userNotificationEventType = options.userNotificationEventType;

    if (options.onCallPolicyExecutionLogId) {
      userOnCallLog.onCallDutyPolicyExecutionLogId =
        options.onCallPolicyExecutionLogId;
    }

    if (options.onCallPolicyId) {
      userOnCallLog.onCallDutyPolicyId = options.onCallPolicyId;
    }

    if (options.onCallDutyPolicyExecutionLogTimelineId) {
      userOnCallLog.onCallDutyPolicyExecutionLogTimelineId =
        options.onCallDutyPolicyExecutionLogTimelineId;
    }

    if (options.onCallPolicyEscalationRuleId) {
      userOnCallLog.onCallDutyPolicyEscalationRuleId =
        options.onCallPolicyEscalationRuleId;
    }

    if (options.userBelongsToTeamId) {
      userOnCallLog.userBelongsToTeamId = options.userBelongsToTeamId;
    }

    if (options.onCallScheduleId) {
      userOnCallLog.onCallDutyScheduleId = options.onCallScheduleId;
    }

    if (options.overridedByUserId) {
      userOnCallLog.overridedByUserId = options.overridedByUserId;
    }

    return userOnCallLog;
  }

  /*
   * The person an on-call policy pages joins the channels of the record it
   * pages for - an incident, an alert, or an incident or alert episode -
   * whose rules add on-call responders ("On-call responders, as they are
   * paged"). Each page adds the person paged, the first escalation rule's
   * and the later ones', repeats included; somebody in the channel already
   * is not invited again.
   */
  @CaptureSpan()
  public async runWorkspaceRulesForOnCallNotification(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    incidentEpisodeId?: ObjectID | undefined;
    alertEpisodeId?: ObjectID | undefined;
    userId: ObjectID;
  }): Promise<void> {
    const records: Array<{
      notificationFor: {
        incidentId?: ObjectID;
        alertId?: ObjectID;
        incidentEpisodeId?: ObjectID;
        alertEpisodeId?: ObjectID;
      };
      eventType: NotificationRuleEventType;
      getChannels: () => Promise<Array<NotificationRuleWorkspaceChannel>>;
    }> = [];

    if (data.incidentId) {
      const incidentId: ObjectID = data.incidentId;
      records.push({
        notificationFor: { incidentId: incidentId },
        eventType: NotificationRuleEventType.Incident,
        getChannels: () => {
          return IncidentService.getWorkspaceChannelForIncident({
            incidentId: incidentId,
          });
        },
      });
    }

    if (data.alertId) {
      const alertId: ObjectID = data.alertId;
      records.push({
        notificationFor: { alertId: alertId },
        eventType: NotificationRuleEventType.Alert,
        getChannels: () => {
          return AlertService.getWorkspaceChannelForAlert({
            alertId: alertId,
          });
        },
      });
    }

    if (data.incidentEpisodeId) {
      const episodeId: ObjectID = data.incidentEpisodeId;
      records.push({
        notificationFor: { incidentEpisodeId: episodeId },
        eventType: NotificationRuleEventType.IncidentEpisode,
        getChannels: () => {
          return IncidentEpisodeService.getWorkspaceChannelForEpisode({
            episodeId: episodeId,
          });
        },
      });
    }

    if (data.alertEpisodeId) {
      const episodeId: ObjectID = data.alertEpisodeId;
      records.push({
        notificationFor: { alertEpisodeId: episodeId },
        eventType: NotificationRuleEventType.AlertEpisode,
        getChannels: () => {
          return AlertEpisodeService.getWorkspaceChannelForEpisode({
            episodeId: episodeId,
          });
        },
      });
    }

    // A page is for one record.
    if (records.length !== 1) {
      throw new BadDataException(
        records.length === 0
          ? ON_CALL_INVITE_RECORD_MISSING_MESSAGE
          : ON_CALL_INVITE_RECORDS_MIXED_MESSAGE,
      );
    }

    for (const record of records) {
      /*
       * The record's channels, every workspace's: read once for the person
       * paged, where the rules read them again for each workspace (#12333).
       * Read for each person, never kept for the level: a channel opened
       * while a level pages its people adds whoever was paged before it,
       * and everybody paged after joins it here. No channel, nothing to
       * join, and no rule to read.
       */
      const workspaceChannels: Array<NotificationRuleWorkspaceChannel> =
        await record.getChannels();

      if (workspaceChannels.length === 0) {
        continue;
      }

      /*
       * The rules that created one of the record's channels and add
       * on-call responders. This used to read the rules that invite owners:
       * a rule that invited on-call users but not owners never added the
       * person it paged, and a rule that invited owners but not on-call
       * users added everybody paged. The project's rules are read once for
       * everybody a level pages (SharedReads).
       */
      const notificationRules: Array<WorkspaceNotificationRule> =
        await WorkspaceNotificationRuleService.getNotificationRulesWhereOnCallIsTrue(
          {
            projectId: data.projectId!,
            notificationFor: record.notificationFor,
            notificationRuleEventType: record.eventType,
            recordChannels: workspaceChannels,
          },
        );

      /*
       * Each person is invited on their own, as soon as they are paged: a
       * workspace invites people one at a time, and one it refuses stops
       * the invitations after it in the same call.
       */
      WorkspaceNotificationRuleService.inviteUsersBasedOnRulesAndWorkspaceChannels(
        {
          notificationRules: notificationRules,
          projectId: data.projectId!,
          workspaceChannels: workspaceChannels,
          userIds: [data.userId],
          notificationFor: record.notificationFor,
        },
      ).catch((error: Error) => {
        logger.error(error, {
          projectId: data.projectId?.toString(),
          userId: data.userId?.toString(),
        } as LogAttributes);
      });
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const carrier: RuleColumnCarrier =
      createBy.data as unknown as RuleColumnCarrier;

    /*
     * THE OWNERSHIP COLUMN IS REDUCED TO ONE SPELLING BEFORE ANYTHING READS IT,
     * and it has to happen here, first, rather than inside the guard below.
     *
     * `userId` and `user` are two decorated members over one join column. Every
     * check from this line down — the roster check, the method-ownership check,
     * the create invariants, CreatePermission's own ownership gate, and the
     * audit line after the write — asks "who does this row belong to", and each
     * of them would otherwise have to answer it from two disagreeing sources.
     * A payload carrying `user: { _id: <somebody else> }` and no `userId` is
     * the concrete failure: the guard reads the scalar, finds nothing, falls
     * back to the actor and validates a self-write, while TypeORM writes the
     * relation's id and the row belongs to somebody else entirely.
     *
     * So: refuse a payload whose two spellings disagree, then fold the survivor
     * into the scalar. After these two lines `createBy.data.userId` is the
     * single, authoritative owner, and it is the value that will be persisted.
     *
     * Deliberately NOT behind the root short-circuit that guards the checks
     * below. This is a reduction of the payload rather than a permission
     * decision, and an internal caller writing an ambiguous row would be just
     * as ambiguous a row.
     */
    UserNotificationRuleAdminService.assertOneRuleOwner(carrier);
    UserNotificationRuleAdminService.collapseRuleOwnerRelationOnCreate(carrier);

    await this.assertWriteIsPermittedForRuleOwner(createBy);

    /*
     * Ambiguity is refused, then removed — in that order, and only after the
     * ownership guard above has had its say. A payload that names two different
     * methods for one channel is a payload nobody legitimately sends, and one
     * that names the same method twice is folded down to a single spelling so
     * that the invariants below, and the ORM after them, are reading the one
     * value that will actually be written.
     */
    UserNotificationRuleAdminService.assertOneMethodPerNotificationChannel(
      carrier,
    );
    UserNotificationRuleAdminService.collapseNotificationMethodRelationsOnCreate(
      carrier,
    );

    const hasNotificationMethod: boolean =
      UserNotificationRuleAdminService.carriesAnyNotificationMethod(carrier);

    this.assertRuleIsCoherent({
      isOptOut: Boolean(createBy.data.isOptOut),
      hasNotificationMethod: hasNotificationMethod,
    });

    this.assertRepeatIsForPushRule({
      repeatEveryMinutes: carrier["repeatEveryMinutes"],
      hasPushMethod: Boolean(carrier["userPushId"] || carrier["userPush"]),
    });

    return {
      createBy,
      carryForward: null,
    };
  }

  /*
   * A push notification level the delivery path knows, or none at all - left
   * out, the column's default (Critical) is stored.
   *
   * Anything else is refused rather than stored. The delivery path treats
   * every value but Standard as Critical, so a typo such as "standard" would
   * otherwise be saved without complaint and keep ringing a phone through Do
   * Not Disturb for a severity its owner had just asked to be quiet. Null is
   * refused for the same reason and because the column is NOT NULL: the
   * database would refuse it anyway, in words nobody can act on.
   */
  private assertPushNotificationLevelIsKnown(value: unknown): void {
    if (value === undefined || isPushNotificationLevel(value)) {
      return;
    }

    throw new BadDataException(
      `Push notification level must be one of: ${PUSH_NOTIFICATION_LEVELS.join(", ")}.`,
    );
  }

  /*
   * What the on-call log's timeline says as a push goes out: which repeat it
   * is, when it is one, so a page sent again reads as such and not as the
   * same push logged twice.
   */
  private getPushSendingStatusMessage(
    repeatNumber: number | undefined,
  ): string {
    if (repeatNumber && repeatNumber > 0) {
      return `Sending push notification to device again (repeat ${repeatNumber} of ${MAX_NOTIFICATION_REPEATS}, until acknowledged).`;
    }

    return `Sending push notification to device.`;
  }

  /*
   * A repeat interval the On-Call Rules page offers, or none at all. Anything
   * else is refused rather than stored: the worker would read an unknown
   * interval as "do not repeat", and a responder who asked for a phone that
   * keeps ringing would get one push.
   */
  private assertRepeatEveryMinutesIsKnown(value: unknown): void {
    if (value === undefined || isRepeatEveryMinutes(value)) {
      return;
    }

    throw new BadDataException(
      `Repeat every minutes must be one of: ${[
        NO_NOTIFICATION_REPEAT,
        ...REPEAT_EVERY_MINUTES_OPTIONS,
      ].join(", ")}.`,
    );
  }

  /*
   * Repeating is for push notification rules. A call or a text sent again
   * every minute costs the project money and a phone number its reputation,
   * and the option is only offered on a push rule.
   */
  private assertRepeatIsForPushRule(data: {
    repeatEveryMinutes: unknown;
    hasPushMethod: boolean;
  }): void {
    if (
      getRepeatEveryMinutes(data.repeatEveryMinutes) !==
        NO_NOTIFICATION_REPEAT &&
      !data.hasPushMethod
    ) {
      throw new BadDataException(
        "Only push notification rules can repeat until acknowledged.",
      );
    }
  }

  /*
   * The level and the repeat interval are value checks, so they are refused
   * before the database is asked anything: the base hooks run this before
   * their project check, and this service's onBeforeCreate / onBeforeUpdate
   * call the base hooks first.
   */
  protected override async checkCreateBeforeReferences(
    createBy: CreateBy<Model>,
  ): Promise<void> {
    this.assertPushNotificationLevelIsKnown(
      (createBy.data as unknown as RuleColumnCarrier)["pushNotificationLevel"],
    );
    this.assertRepeatEveryMinutesIsKnown(
      (createBy.data as unknown as RuleColumnCarrier)["repeatEveryMinutes"],
    );
  }

  // As checkCreateBeforeReferences: before the project check.
  protected override async checkUpdateBeforeReferences(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    this.assertPushNotificationLevelIsKnown(
      (updateBy.data as unknown as RuleColumnCarrier)["pushNotificationLevel"],
    );
    this.assertRepeatEveryMinutesIsKnown(
      (updateBy.data as unknown as RuleColumnCarrier)["repeatEveryMinutes"],
    );
  }

  /**
   * The two invariants that decide whether a rule row means anything, enforced
   * from one place because create and update can each break both of them.
   *
   * An opt-out row is how a user says "deliberately do not page me for this rule
   * type at this severity". It carries the rule type and the severity and
   * nothing else — a method on it would be self-contradictory (reach me here;
   * also never reach me), and its whole purpose is to make silence explicit so
   * that every OTHER zero-rule case can be treated as misconfiguration and
   * rescued by the fallback. A rule that is NOT opt-out and names no method is
   * the mirror failure: it looks like coverage on every screen and delivers
   * nothing.
   *
   * The wording of both messages is load-bearing — the dashboard and the API
   * docs quote them — so they are written once here rather than once per path.
   */
  private assertRuleIsCoherent(data: {
    isOptOut: boolean;
    hasNotificationMethod: boolean;
  }): void {
    if (data.isOptOut && data.hasNotificationMethod) {
      throw new BadDataException(
        "An opt-out notification rule cannot have a notification method. Remove the notification method, or turn off opt-out.",
      );
    }

    if (!data.isOptOut && !data.hasNotificationMethod) {
      throw new BadDataException(
        "Call, SMS, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost, Webhook, Custom Channel, Email, or Push notification is required",
      );
    }
  }

  /**
   * The create-path half of the on-behalf-of guards (audit R1 and R3).
   *
   * CreatePermission.checkCreateOwnership decides WHETHER a caller may name
   * somebody else in the ownership column: CurrentUser-only callers may not, a
   * caller holding a real role permission in the model's create list may. That
   * check is deliberately permission-shaped and value-blind past that point —
   * it has no notion of a project roster and no notion of what the rest of the
   * row says. Both of those are checked here, because both of them are how the
   * widened permission turns into somebody else's pages.
   *
   * Root and master-admin writes are exempt, matching the short-circuit at the
   * top of CreatePermission. Every internal seeder (default rules on method
   * verification, invitation acceptance, migrations) builds the ownership
   * column and the method reference from one and the same userId, so the guard
   * could only ever cost them a query per row; and the delivery-time check in
   * executeNotificationRuleItem is the backstop that keeps even an internally
   * written bad row from being acted on.
   */
  private async assertWriteIsPermittedForRuleOwner(
    createBy: CreateBy<Model>,
  ): Promise<void> {
    if (createBy.props.isRoot || createBy.props.isMasterAdmin) {
      return;
    }

    /*
     * The owner under either of its names. onBeforeCreate has already folded
     * the `user` relation into `userId`, but this reads both all the same, so
     * the checks below never depend on that order: a payload spelling the
     * owner as `user: { _id }` alone is answered about that user, never about
     * the actor.
     *
     * The fallback to props.userId is a different thing and stays: an omitted
     * ownership column means "for myself". CreatePermission stamps props.userId
     * onto it, but it does so AFTER this hook has run, so the value is not on
     * the model yet and reading the owner alone would treat every ordinary
     * self-service create as an unowned row.
     */
    const ruleOwnerUserId: ObjectID | undefined =
      RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        ["userId", "user"],
        "User",
      ) || createBy.props.userId;

    if (!ruleOwnerUserId) {
      throw new BadDataException(
        "A notification rule must belong to a user. Sign in as the user this rule is for, or name the user the rule belongs to.",
      );
    }

    const actorUserId: ObjectID | undefined = createBy.props.userId;

    const isWritingForSomebodyElse: boolean =
      !actorUserId || actorUserId.toString() !== ruleOwnerUserId.toString();

    if (isWritingForSomebodyElse) {
      /*
       * R1. Holding an administrative permission is a claim about a PROJECT, so
       * it can only ever authorise writing for users of that project. Without
       * this, one throwaway project where the caller is an admin would license
       * writing notification rules for any user id in the installation.
       */
      await UserNotificationRuleAdminService.assertTargetUserIsProjectMember({
        targetUserId: ruleOwnerUserId,
        props: createBy.props,
      });
    }

    /*
     * R3, and note that it runs for a self-write too. "userId is me, but the
     * email row I am pointing at is yours" is the mirror image of the hijack —
     * it does not steal my pages, it copies them to your inbox — and it was
     * writable long before this phase widened anything.
     */
    const references: Array<NotificationMethodReference> =
      UserNotificationRuleAdminService.collectNotificationMethodReferences(
        createBy.data as unknown as RuleColumnCarrier,
      );

    await UserNotificationRuleAdminService.assertNotificationMethodsBelongToUser(
      {
        ownerUserId: ruleOwnerUserId,
        references: references,
      },
    );
  }

  /*
   * R6 for the create path.
   *
   * Keyed on the actor the SERVER resolved (props.userId) against the userId
   * the row was actually PERSISTED with — read off createdItem, after
   * CreatePermission has had its say and after the insert. Nothing in the
   * request body reaches this comparison, because the body is the thing being
   * audited.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const actorUserId: ObjectID | undefined = onCreate.createBy.props.userId;
    const ruleOwnerUserId: ObjectID | undefined = createdItem.userId;

    if (
      actorUserId &&
      ruleOwnerUserId &&
      actorUserId.toString() !== ruleOwnerUserId.toString()
    ) {
      await UserNotificationRuleAdminService.recordAdminRuleChange({
        action: AuditLogAction.Create,
        actorUserId: actorUserId,
        ownerUserId: ruleOwnerUserId,
        projectId: createdItem.projectId || onCreate.createBy.props.tenantId,
        ruleId: createdItem.id,
        after: createdItem,
        notifyOwner: true,
        props: onCreate.createBy.props,
      });
    }

    return createdItem;
  }

  /**
   * The update-path half of R3, plus the read that R6 needs.
   *
   * The rule's owner is re-read FROM THE DATABASE here and never taken from
   * updateBy.data. That is the whole point of the hook: on update the caller
   * controls the body, so a userId in it is a claim ("this row is mine") made
   * by exactly the party the guard exists to doubt. The persisted value is the
   * only one that decides whose pages the row selects, so it is the only one
   * worth comparing a method's owner against.
   *
   * The lookup runs with isRoot rather than the caller's own props on purpose.
   * Scoping it to what the CALLER can READ would let a caller who cannot see a
   * row edit it unchecked — the query would simply return nothing and the loop
   * below would have nothing to reject. Read permission and write permission are
   * different lists, and it is the write one that decides what this hook has to
   * answer for.
   *
   * The ROWS, on the other hand, are the ones the write reaches. Root props
   * remove the caller's visibility from the answer; they must not also remove
   * the caller's ENTITLEMENT from it. findRowsAndHoldUpdateToThem reads the
   * rows the update writes - for a member, the rules their update permission
   * reaches - and holds the update to them, so every row written is a row
   * checked here.
   *
   * The rows are carried forward so onUpdateSuccess can audit against the
   * owner as it stood BEFORE the write, without a second read and without
   * trusting anything the request said.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const patch: RuleColumnCarrier =
      updateBy.data as unknown as RuleColumnCarrier;

    const references: Array<NotificationMethodReference> =
      UserNotificationRuleAdminService.collectNotificationMethodReferences(
        patch,
      );

    const isInternalWrite: boolean = Boolean(
      updateBy.props.isRoot || updateBy.props.isMasterAdmin,
    );

    /*
     * Three reasons to read the affected rows, and only one of them is R3. An
     * actor id means this write might be somebody editing somebody else's
     * configuration, which R6 has to be able to report on even when no method FK
     * is being touched; and a patch that touches `isOptOut` or any method column
     * can break a row-level invariant that is only visible once the patch is
     * laid over the row it is being applied to.
     */
    const touchesRuleCoherence: boolean =
      patch["isOptOut"] !== undefined ||
      UserNotificationRuleAdminService.mentionsAnyNotificationMethodColumn(
        patch,
      );

    /*
     * A patch that turns repeating on, or moves a rule off its push device,
     * can leave a repeating rule that pages something other than a phone -
     * visible only once the patch is laid over the row.
     */
    const touchesRepeat: boolean =
      getRepeatEveryMinutes(patch["repeatEveryMinutes"]) !==
        NO_NOTIFICATION_REPEAT ||
      UserNotificationRuleAdminService.mentionsAnyNotificationMethodColumn(
        patch,
      );

    const needsAffectedRules: boolean =
      (references.length > 0 && !isInternalWrite) ||
      touchesRuleCoherence ||
      touchesRepeat ||
      Boolean(updateBy.props.userId);

    if (!needsAffectedRules) {
      return {
        updateBy,
        carryForward: null,
      };
    }

    const affectedRules: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        userId: true,
        projectId: true,
        ruleType: true,
        notifyAfterMinutes: true,
        pushNotificationLevel: true,
        repeatEveryMinutes: true,
        isOptOut: true,
        incidentSeverityId: true,
        alertSeverityId: true,
        userEmailId: true,
        userSmsId: true,
        userCallId: true,
        userWhatsAppId: true,
        userTelegramId: true,
        userSlackId: true,
        userMicrosoftTeamsId: true,
        userMattermostId: true,
        userPushId: true,
        userWebhookId: true,
        customNotificationChannelId: true,
      },
    );

    if (references.length > 0 && !isInternalWrite) {
      /*
       * One validation per DISTINCT owner rather than per row. A bulk update
       * across twenty of one user's rules asks the same question twenty times,
       * and each question costs a lookup per referenced method.
       */
      const validatedOwnerIds: Set<string> = new Set<string>();

      for (const affectedRule of affectedRules) {
        const ownerKey: string = affectedRule.userId?.toString() || "";

        if (validatedOwnerIds.has(ownerKey)) {
          continue;
        }

        validatedOwnerIds.add(ownerKey);

        await UserNotificationRuleAdminService.assertNotificationMethodsBelongToUser(
          {
            ownerUserId: affectedRule.userId,
            references: references,
          },
        );
      }
    }

    /*
     * Ambiguity is refused here as it is on create, but NOT folded away. The
     * relation members are `update: []` on this model while the `*Id` members
     * are open to an administrator, so rewriting one spelling into the other
     * would smuggle a column write past the very ColumnPermission check that
     * runs immediately after this hook. Refusal leaves nothing for the ORM to
     * choose between without moving a value across a permission boundary.
     */
    UserNotificationRuleAdminService.assertOneMethodPerNotificationChannel(
      patch,
    );

    if (touchesRuleCoherence) {
      /*
       * The create-time invariants, re-checked per affected row.
       *
       * They were enforced only on create, which left update as a way to reach
       * the states create refuses: flip `isOptOut` on a rule that carries an
       * email and you have a row that says both "reach me here" and "never
       * reach me"; null the last method on a rule that is not opt-out and you
       * have a row that looks like coverage on every screen and delivers
       * nothing — indistinguishable, to the fallback, from a deliberate choice
       * to stay silent. Neither is visible from the patch alone, which is why
       * this waits until the affected rows have been read.
       */
      for (const affectedRule of affectedRules) {
        const methodIdsAfterPatch: Array<ObjectID> =
          UserNotificationRuleAdminService.getNotificationMethodIdsAfterPatch({
            patch: patch,
            currentRow: affectedRule as unknown as RuleColumnCarrier,
          });

        const isOptOutAfterPatch: boolean =
          patch["isOptOut"] !== undefined
            ? Boolean(patch["isOptOut"])
            : Boolean(affectedRule.isOptOut);

        this.assertRuleIsCoherent({
          isOptOut: isOptOutAfterPatch,
          hasNotificationMethod: methodIdsAfterPatch.length > 0,
        });
      }
    }

    if (touchesRepeat) {
      for (const affectedRule of affectedRules) {
        /*
         * The push device the row pages once the patch is laid over it, read
         * with the ORM's precedence as getNotificationMethodIdsAfterPatch
         * reads every method: the relation slot when the patch has it, then
         * the id column, then the row as it stands.
         */
        const userPushAfterPatch: unknown =
          patch["userPush"] !== undefined
            ? patch["userPush"]
            : patch["userPushId"] !== undefined
              ? patch["userPushId"]
              : affectedRule.userPushId;

        this.assertRepeatIsForPushRule({
          repeatEveryMinutes:
            patch["repeatEveryMinutes"] !== undefined
              ? patch["repeatEveryMinutes"]
              : affectedRule.repeatEveryMinutes,
          hasPushMethod: Boolean(resolveReferenceId(userPushAfterPatch)),
        });
      }
    }

    return {
      updateBy,
      carryForward: {
        affectedRules: affectedRules,
      },
    };
  }

  /*
   * R6 for the update path.
   *
   * Every row whose PERSISTED owner is somebody other than the actor gets an
   * audit entry; the owner gets at most one mail no matter how many of their
   * rules one request touched, because twenty copies of "an admin changed your
   * rules" is a message people learn to delete rather than read.
   *
   * `updatedItemIds` is the set of rows the write ACTUALLY touched, and the
   * carried-forward rows are filtered down to it. The two can differ: the hook
   * read every row the (narrowed) query matched, while _updateBy applies the
   * caller's own skip/limit and drops rows that were hard-deleted between the
   * two. Reporting an unchanged row would put a change in the audit trail that
   * never happened and mail somebody about it.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const actorUserId: ObjectID | undefined = onUpdate.updateBy.props.userId;

    if (!actorUserId) {
      return onUpdate;
    }

    const affectedRules: Array<Model> =
      (onUpdate.carryForward?.affectedRules as Array<Model> | undefined) || [];

    const updatedIds: Set<string> = new Set<string>(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    await this.reportAdministrativeChange({
      action: AuditLogAction.Update,
      actorUserId: actorUserId,
      rules: affectedRules.filter((rule: Model): boolean => {
        return Boolean(rule.id && updatedIds.has(rule.id.toString()));
      }),
      updatedFields: onUpdate.updateBy.data as unknown as JSONObject,
      props: onUpdate.updateBy.props,
    });

    return onUpdate;
  }

  /**
   * R6, factored out because create, update and delete all owe the same debt.
   *
   * One audit entry per ROW, because that is what an investigator reconstructs
   * a timeline from, and at most one mail per PERSON, because one request that
   * touches twenty of somebody's rules is still one thing that happened to
   * them.
   *
   * Rules the actor owns are skipped: configuring your own paging is not an
   * administrative act and does not need announcing to yourself.
   */
  private async reportAdministrativeChange(data: {
    action: AuditLogAction;
    actorUserId: ObjectID;
    rules: Array<Model>;
    updatedFields?: JSONObject | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const notifiedOwnerIds: Set<string> = new Set<string>();

    for (const rule of data.rules) {
      const ruleOwnerUserId: ObjectID | undefined = rule.userId;

      if (
        !ruleOwnerUserId ||
        ruleOwnerUserId.toString() === data.actorUserId.toString()
      ) {
        continue;
      }

      const ownerKey: string = ruleOwnerUserId.toString();
      const isFirstRuleForThisOwner: boolean = !notifiedOwnerIds.has(ownerKey);
      notifiedOwnerIds.add(ownerKey);

      await UserNotificationRuleAdminService.recordAdminRuleChange({
        action: data.action,
        actorUserId: data.actorUserId,
        ownerUserId: ruleOwnerUserId,
        projectId: rule.projectId || data.props.tenantId,
        ruleId: rule.id,
        before: rule,
        updatedFields: data.updatedFields,
        notifyOwner: isFirstRuleForThisOwner,
        props: data.props,
      });
    }
  }

  /**
   * The delete-path guard, and the reason it is a guard at all.
   *
   * Deleting somebody's notification rules is the most destructive of the three
   * write verbs and, until this hook existed, the only unguarded one: the model
   * opened `delete` to the administrative permissions, and nothing here noticed.
   * An admin — or anyone who had got hold of an admin session — could remove a
   * responder's entire paging configuration and leave no record and no warning.
   * The person it happened to would find out during an incident.
   *
   * What a delete guard can and cannot be. There is no R3 analogue: a deleted
   * row routes nothing anywhere, so there is no method-versus-owner pair left to
   * disagree. Nor is there an R1 analogue: refusing to delete the rules of
   * somebody who is no longer on the roster would block exactly the cleanup an
   * admin performs after a member leaves. What is left, and what actually
   * matters, is EVIDENTIARY — establish from the database who owned these rows
   * before they cease to exist, because after the write nothing can answer that
   * question and the request body was never allowed to.
   *
   * The rows must be read here rather than in onDeleteSuccess for the same
   * reason: _deleteBy hands the success hook only the ids it deleted, and by
   * then the rows are gone.
   *
   * The rows read are exactly the rows the delete removes, and the delete is
   * held to them (findRowsAndHoldDeleteToThem): the rules of the caller's own
   * project they may delete, in the delete's own window. So the audit trail
   * and the warning name only owners whose rules this delete removed.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    if (!deleteBy.props.userId) {
      /*
       * No actor, nothing to attribute. Workers and migrations delete rules
       * (project teardown, method removal cascades) and an "an administrator
       * deleted your rules" mail for every one of those is how the message
       * that matters gets filtered away.
       */
      return {
        deleteBy,
        carryForward: null,
      };
    }

    const deletedRules: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        userId: true,
        projectId: true,
        ruleType: true,
        notifyAfterMinutes: true,
        pushNotificationLevel: true,
        repeatEveryMinutes: true,
        isOptOut: true,
        incidentSeverityId: true,
        alertSeverityId: true,
        userEmailId: true,
        userSmsId: true,
        userCallId: true,
        userWhatsAppId: true,
        userTelegramId: true,
        userSlackId: true,
        userMicrosoftTeamsId: true,
        userMattermostId: true,
        userPushId: true,
        userWebhookId: true,
        customNotificationChannelId: true,
      },
    );

    return {
      deleteBy,
      carryForward: {
        deletedRules: deletedRules,
      },
    };
  }

  /*
   * R6 for the delete path.
   *
   * Keyed the same way as the other two: the actor the SERVER resolved against
   * the owner the DATABASE recorded, read before the rows were removed. The
   * snapshot carried forward is now the only description of what those rules
   * were, so it is what the audit entry is built from.
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedItemIds: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const actorUserId: ObjectID | undefined = onDelete.deleteBy.props.userId;

    if (!actorUserId) {
      return onDelete;
    }

    const deletedRules: Array<Model> =
      (onDelete.carryForward?.deletedRules as Array<Model> | undefined) || [];

    const deletedIds: Set<string> = new Set<string>(
      deletedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    await this.reportAdministrativeChange({
      action: AuditLogAction.Delete,
      actorUserId: actorUserId,
      /*
       * Only rows the delete actually removed. The hook held the delete to the
       * rows it read, but the delete asks the caller's permission once more and
       * may find fewer of them - a rule removed in between - and a warning
       * about a rule that still exists is a false alarm.
       */
      rules: deletedRules.filter((rule: Model): boolean => {
        return Boolean(rule.id && deletedIds.has(rule.id.toString()));
      }),
      props: onDelete.deleteBy.props,
    });

    return onDelete;
  }

  @CaptureSpan()
  public async addDefaultNotificationRulesForVerifiedMethod(data: {
    projectId: ObjectID;
    userId: ObjectID;
    notificationMethod: NotificationMethodDescriptor;
  }): Promise<void> {
    const { projectId, userId, notificationMethod } = data;

    /*
     * THE PROJECT'S DEFAULT LADDER (#7449, Project.defaultPagingLadder):
     * when the project has one, this method's channel decides its on-call
     * rules. A channel the default names gets a rule at each of its waits in
     * every card ("a call after 5 minutes"); a channel it leaves out gets
     * none, and the project's fallback still reaches somebody who has no
     * rule at all. Without a default - and always for a custom channel,
     * which pages everyone it is set to page - every card pages at once, as
     * it always has. Either way nothing is rewritten: a card that already
     * has a rule for this method keeps it (createSeverityScopedRules).
     */
    const steps: Array<PagingLadderDefaultStep> | null =
      await this.getProjectDefaultLadderStepsForMethod({
        projectId: projectId,
        notificationMethod: notificationMethod,
      });

    const ruleSteps: Array<DefaultRuleStep> =
      steps === null ? [{ notifyAfterMinutes: 0 }] : steps;

    if (ruleSteps.length > 0) {
      /*
       * Read each severity list once and reuse it for both rule types it
       * drives. Incident severities scope both ON_CALL_EXECUTED_INCIDENT and
       * ON_CALL_EXECUTED_INCIDENT_EPISODE; alert severities do the same for
       * their two.
       */
      const incidentSeverityIds: Array<ObjectID> =
        await this.getIncidentSeverityIds(projectId);
      const alertSeverityIds: Array<ObjectID> =
        await this.getAlertSeverityIds(projectId);

      await this.createSeverityScopedRules({
        projectId,
        userId,
        notificationMethod,
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
        severityIds: incidentSeverityIds,
        severityColumn: "incidentSeverityId",
        steps: ruleSteps,
      });

      await this.createSeverityScopedRules({
        projectId,
        userId,
        notificationMethod,
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
        severityIds: alertSeverityIds,
        severityColumn: "alertSeverityId",
        steps: ruleSteps,
      });

      /*
       * The two episode rule types are severity-scoped as well, and used not
       * to be. UserOnCallLogService counts episode rules filtered by a
       * concrete severity id, and the episode rule pages in User Settings
       * scope their tables the same way — so a NULL-severity episode rule
       * matched no page and appeared in no table. Users got "defaults" that
       * were unreachable and invisible at the same time.
       */
      await this.createSeverityScopedRules({
        projectId,
        userId,
        notificationMethod,
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
        severityIds: alertSeverityIds,
        severityColumn: "alertSeverityId",
        steps: ruleSteps,
      });

      await this.createSeverityScopedRules({
        projectId,
        userId,
        notificationMethod,
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
        severityIds: incidentSeverityIds,
        severityColumn: "incidentSeverityId",
        steps: ruleSteps,
      });
    }

    /*
     * These two are about the user's shift, not about anything that fired, so
     * they legitimately have no severity and stay single rules.
     */
    await this.createSingleRule(
      projectId,
      userId,
      notificationMethod,
      NotificationRuleType.WHEN_USER_GOES_ON_CALL,
    );
    await this.createSingleRule(
      projectId,
      userId,
      notificationMethod,
      NotificationRuleType.WHEN_USER_GOES_OFF_CALL,
    );
  }

  /*
   * The steps of the project's default ladder for this method's channel
   * (#7449): what its on-call rules are made at. Null when they are made as
   * they always were, at once - the project has no default (or it could not
   * be read: a verification never fails for it), or the method is a custom
   * channel, which a default never filters. Empty when the default leaves
   * the channel out.
   */
  @CaptureSpan()
  public async getProjectDefaultLadderStepsForMethod(data: {
    projectId: ObjectID;
    notificationMethod: NotificationMethodDescriptor;
  }): Promise<Array<PagingLadderDefaultStep> | null> {
    const column: PagingMethodColumn | undefined = PAGING_METHOD_COLUMNS.find(
      (candidate: PagingMethodColumn): boolean => {
        return Boolean(
          data.notificationMethod[
            candidate as keyof NotificationMethodDescriptor
          ],
        );
      },
    );

    if (!column || column === "customNotificationChannelId") {
      return null;
    }

    let defaultSteps: Array<PagingLadderDefaultStep> = [];

    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { defaultPagingLadder: true },
        props: { isRoot: true },
      });

      defaultSteps = readPagingLadderDefault(project?.defaultPagingLadder);
    } catch (err) {
      logger.error(err);
      return null;
    }

    if (defaultSteps.length === 0) {
      return null;
    }

    return getPagingLadderDefaultStepsForChannel({
      defaultSteps: defaultSteps,
      channel: getChannelForPagingMethodColumn(column),
    });
  }

  private applyNotificationMethod(
    rule: Model,
    descriptor: NotificationMethodDescriptor,
  ): void {
    if (descriptor.userEmailId) {
      rule.userEmailId = descriptor.userEmailId;
    }
    if (descriptor.userSmsId) {
      rule.userSmsId = descriptor.userSmsId;
    }
    if (descriptor.userCallId) {
      rule.userCallId = descriptor.userCallId;
    }
    if (descriptor.userWhatsAppId) {
      rule.userWhatsAppId = descriptor.userWhatsAppId;
    }
    if (descriptor.userTelegramId) {
      rule.userTelegramId = descriptor.userTelegramId;
    }
    if (descriptor.userSlackId) {
      rule.userSlackId = descriptor.userSlackId;
    }
    if (descriptor.userMicrosoftTeamsId) {
      rule.userMicrosoftTeamsId = descriptor.userMicrosoftTeamsId;
    }
    if (descriptor.userMattermostId) {
      rule.userMattermostId = descriptor.userMattermostId;
    }
    if (descriptor.userWebhookId) {
      rule.userWebhookId = descriptor.userWebhookId;
    }

    if (descriptor.customNotificationChannelId) {
      rule.customNotificationChannelId = descriptor.customNotificationChannelId;
    }
    if (descriptor.userPushId) {
      rule.userPushId = descriptor.userPushId;
    }
  }

  private getNotificationMethodQuery(
    descriptor: NotificationMethodDescriptor,
  ): Record<string, ObjectID> {
    const query: Record<string, ObjectID> = {};
    if (descriptor.userEmailId) {
      query["userEmailId"] = descriptor.userEmailId;
    }
    if (descriptor.userSmsId) {
      query["userSmsId"] = descriptor.userSmsId;
    }
    if (descriptor.userCallId) {
      query["userCallId"] = descriptor.userCallId;
    }
    if (descriptor.userWhatsAppId) {
      query["userWhatsAppId"] = descriptor.userWhatsAppId;
    }
    if (descriptor.userTelegramId) {
      query["userTelegramId"] = descriptor.userTelegramId;
    }
    if (descriptor.userSlackId) {
      query["userSlackId"] = descriptor.userSlackId;
    }
    if (descriptor.userMicrosoftTeamsId) {
      query["userMicrosoftTeamsId"] = descriptor.userMicrosoftTeamsId;
    }
    if (descriptor.userMattermostId) {
      query["userMattermostId"] = descriptor.userMattermostId;
    }
    if (descriptor.userWebhookId) {
      query["userWebhookId"] = descriptor.userWebhookId;
    }

    if (descriptor.customNotificationChannelId) {
      query["customNotificationChannelId"] =
        descriptor.customNotificationChannelId;
    }
    if (descriptor.userPushId) {
      query["userPushId"] = descriptor.userPushId;
    }
    return query;
  }

  private async getIncidentSeverityIds(
    projectId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const incidentSeverities: Array<IncidentSeverity> =
      await IncidentSeverityService.findBy({
        query: {
          projectId,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
        },
      });

    return incidentSeverities.map((severity: IncidentSeverity): ObjectID => {
      return severity.id!;
    });
  }

  private async getAlertSeverityIds(
    projectId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const alertSeverities: Array<AlertSeverity> =
      await AlertSeverityService.findBy({
        query: {
          projectId,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
        },
      });

    return alertSeverities.map((severity: AlertSeverity): ObjectID => {
      return severity.id!;
    });
  }

  /*
   * Seed a severity-scoped rule type's rules for one method: in every
   * severity, a rule at each step's wait (one, at once, unless the project's
   * default ladder says otherwise), skipping any severity where the user
   * already has a rule of this method and type. The duplicate check is keyed
   * on the same columns the write sets, so re-verifying a method never
   * doubles a user's rules — and therefore never doubles their pages — and
   * a rule somebody has is never rewritten.
   */
  private async createSeverityScopedRules(data: {
    projectId: ObjectID;
    userId: ObjectID;
    notificationMethod: NotificationMethodDescriptor;
    ruleType: NotificationRuleType;
    severityIds: Array<ObjectID>;
    severityColumn: "incidentSeverityId" | "alertSeverityId";
    steps: ReadonlyArray<DefaultRuleStep>;
  }): Promise<void> {
    for (const severityId of data.severityIds) {
      const existingRule: Model | null = await this.findOneBy({
        query: {
          projectId: data.projectId,
          userId: data.userId,
          ...this.getNotificationMethodQuery(data.notificationMethod),
          [data.severityColumn]: severityId,
          ruleType: data.ruleType,
        } as any,
        props: {
          isRoot: true,
        },
      });

      if (existingRule) {
        continue;
      }

      for (const step of data.steps) {
        const rule: Model = new Model();
        rule.projectId = data.projectId;
        rule.userId = data.userId;
        this.applyNotificationMethod(rule, data.notificationMethod);
        rule[data.severityColumn] = severityId;
        rule.notifyAfterMinutes = step.notifyAfterMinutes;
        rule.ruleType = data.ruleType;

        // A push step's sound and repeat, from the default (#7449).
        if (data.notificationMethod.userPushId) {
          if (step.pushNotificationLevel) {
            rule.pushNotificationLevel = step.pushNotificationLevel;
          }

          if (step.repeatEveryMinutes !== undefined) {
            rule.repeatEveryMinutes = step.repeatEveryMinutes;
          }
        }

        await this.create({
          data: rule,
          props: {
            isRoot: true,
          },
        });
      }
    }
  }

  private async createSingleRule(
    projectId: ObjectID,
    userId: ObjectID,
    notificationMethod: NotificationMethodDescriptor,
    ruleType: NotificationRuleType,
  ): Promise<void> {
    const existingRule: Model | null = await this.findOneBy({
      query: {
        projectId,
        userId,
        ...this.getNotificationMethodQuery(notificationMethod),
        ruleType,
      } as any,
      props: {
        isRoot: true,
      },
    });

    if (existingRule) {
      return;
    }

    const rule: Model = new Model();
    rule.projectId = projectId;
    rule.userId = userId;
    this.applyNotificationMethod(rule, notificationMethod);
    rule.notifyAfterMinutes = 0;
    rule.ruleType = ruleType;

    await this.create({
      data: rule,
      props: {
        isRoot: true,
      },
    });
  }

  @CaptureSpan()
  public async addDefaultNotificationRuleForUser(
    projectId: ObjectID,
    userId: ObjectID,
    email: Email,
  ): Promise<void> {
    let userEmail: UserEmail | null = await UserEmailService.findOneBy({
      query: {
        projectId,
        userId,
        email,
      },
      props: {
        isRoot: true,
      },
    });

    if (!userEmail) {
      userEmail = new UserEmail();
      userEmail.projectId = projectId;
      userEmail.userId = userId;
      userEmail.email = email;
      userEmail.isVerified = true;

      userEmail = await UserEmailService.create({
        data: userEmail,
        props: {
          isRoot: true,
        },
      });
    }

    await this.addDefaultNotificationRulesForVerifiedMethod({
      projectId,
      userId,
      notificationMethod: {
        userEmailId: userEmail.id!,
      },
    });

    await this.addCustomChannelsPagingEveryoneForUser({ projectId, userId });
  }

  /*
   * Somebody who joins a project gets every custom channel that pages
   * everyone in their default rules, as they get their email - the channel
   * was added to everybody else's when it started paging everyone
   * (AddCustomChannelToEveryonesRules). Best effort: a channel that cannot
   * be added must not stop the person joining.
   */
  @CaptureSpan()
  public async addCustomChannelsPagingEveryoneForUser(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<void> {
    let channels: Array<CustomNotificationChannel> = [];

    try {
      channels =
        await CustomNotificationChannelService.getChannelsPagingEveryone();
    } catch (err) {
      logger.error(err);
      return;
    }

    for (const channel of channels) {
      try {
        await this.addDefaultNotificationRulesForVerifiedMethod({
          projectId: data.projectId,
          userId: data.userId,
          notificationMethod: {
            customNotificationChannelId: channel.id!,
          },
        });
      } catch (err) {
        logger.error(err);
      }
    }
  }

  /**
   * What this user would lose by deleting these notification rules.
   *
   * Ask this BEFORE deleting. It reads and returns; it writes nothing and
   * refuses nothing, and the caller is expected to go ahead and delete anyway
   * if that is what the human wants after reading it.
   *
   * The rule ids are INTERSECTED with the rules this user actually has in this
   * project rather than trusted — the read is scoped by (projectId, userId) in
   * the query itself, so an id belonging to somebody else, or to another
   * project, simply matches nothing and contributes nothing to the answer.
   * That is the only place row scoping can come from: a column access list
   * cannot restrict WHICH ROWS a caller sees, because Permission.CurrentUser is
   * auto-granted to every authenticated caller and so never means "only my own
   * row".
   *
   * An empty id list is legal and returns a zero-deletion impact, which is
   * still worth something: it carries this user's responder status, their
   * reachability and whether the project's fallback is on.
   *
   * ---------------------------------------------------------------------------
   * WHO READS THIS. READ THIS BEFORE ASSUMING IT GUARDS ANYTHING.
   *
   * This method has NO production caller. getNotificationMethodDeletionImpact
   * below has one: the administrator's Remove on a member's notification method
   * (UserNotificationMethodAdminService.getDeletionPreview, behind the
   * user-notification-method-admin deletion-impact route), which reads its
   * counts and its reachability - not its warnings - for the confirmation
   * dialog. That is the case this exists for: an administrator cannot read
   * somebody ELSE's rules in the browser.
   *
   * A person deleting their OWN method or rule is guarded client-side, in
   * App/FeatureSet/Dashboard/src/Components/NotificationMethods/NotificationMethod.tsx
   * (useNotificationMethodDeleteGuard + DeletionImpactModal), which computes the
   * coverage from their own rules in the browser: they can read all of them,
   * and one user's rule set is small and bounded.
   *
   * What this holds that the browser copy cannot: it reads EVERY rule for the
   * user rather than a page, and it derives a rule's severity from the column
   * its RULE TYPE dictates rather than whichever column happens to be populated.
   *
   * Nothing here enforces anything server-side. A deletion is not validated,
   * refused or even observed by this service. If you are reading this because
   * you assumed the server checked, it does not.
   * ---------------------------------------------------------------------------
   */
  @CaptureSpan()
  public async getRuleDeletionImpact(data: {
    projectId: ObjectID;
    userId: ObjectID;
    notificationRuleIds: Array<ObjectID>;
  }): Promise<NotificationDeletionImpact> {
    const targetRuleIds: Set<string> = new Set<string>(
      data.notificationRuleIds.map((ruleId: ObjectID): string => {
        return ruleId.toString();
      }),
    );

    return this.computeDeletionImpact({
      projectId: data.projectId,
      userId: data.userId,
      isBeingDeleted: (rule: Model): boolean => {
        return targetRuleIds.has(rule.id?.toString() || "");
      },
      deletedMethod: undefined,
    });
  }

  /**
   * What this user would lose by deleting one notification method.
   *
   * This is the dangerous one. Deleting a method is not a small write: every
   * method foreign key on UserNotificationRule is onDelete: "CASCADE", and each
   * method service deletes the same rows itself in onBeforeDelete, so removing
   * one phone number takes every rule that pointed at it with it. Somebody
   * tidying up an old number has no reason to expect that, and nothing on the
   * screen tells them.
   *
   * The method row is looked up scoped by projectId, and the userId comes from
   * the ROW rather than from the caller. Both matter: the projectId scope is
   * what stops a caller probing method ids from other projects, and taking the
   * userId from the row is what stops a caller asking for one user's method
   * under another user's name and getting an answer that belongs to neither.
   */
  @CaptureSpan()
  public async getNotificationMethodDeletionImpact(data: {
    projectId: ObjectID;
    methodType: ReadinessMethodType;
    methodId: ObjectID;
  }): Promise<NotificationDeletionImpact> {
    const method: DeletedNotificationMethod =
      await this.resolveNotificationMethod(data);

    return this.computeDeletionImpact({
      projectId: data.projectId,
      userId: method.userId,
      isBeingDeleted: (rule: Model): boolean => {
        return (
          this.getRuleMethodId(rule, data.methodType)?.toString() ===
          data.methodId.toString()
        );
      },
      deletedMethod: method,
    });
  }

  /**
   * Read the method row being deleted, scoped to the project, and reduce it to
   * the three things the preview needs: whose it is, which channel it is on,
   * and whether it was ever verified.
   *
   * Webhooks report isVerified: true with no column behind it. UserWebhook has
   * no verification concept at all — its presence IS the whole test, which is
   * how the fallback treats it and how readiness reports it — so calling it
   * unverified here would tell somebody that deleting the one channel
   * guaranteed to work costs them nothing.
   */
  private async resolveNotificationMethod(data: {
    projectId: ObjectID;
    methodType: ReadinessMethodType;
    methodId: ObjectID;
  }): Promise<DeletedNotificationMethod> {
    const query: {
      _id: ObjectID;
      projectId: ObjectID;
    } = {
      _id: data.methodId,
      projectId: data.projectId,
    };

    const props: { isRoot: boolean } = {
      isRoot: true,
    };

    type ResolvedRow = {
      userId?: ObjectID | undefined;
      isVerified?: boolean | undefined;
      isAddedByAdmin?: boolean | undefined;
    } | null;

    let row: ResolvedRow = null;
    let isVerified: boolean = false;
    let isUsableUnverified: boolean = false;

    if (data.methodType === ReadinessMethodType.Email) {
      row = await UserEmailService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.SMS) {
      row = await UserSmsService.findOneBy({
        query: query,
        select: {
          _id: true,
          userId: true,
          isVerified: true,
          isAddedByAdmin: true,
        },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
      if (!isVerified && row?.isAddedByAdmin) {
        const allowUnverifiedAdminPhoneNotifications: boolean =
          await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications();
        isUsableUnverified = isPhoneNotificationMethodUsableForDelivery({
          isVerified: false,
          isAddedByAdmin: true,
          allowUnverifiedAdminPhoneNotifications,
        });
      }
    } else if (data.methodType === ReadinessMethodType.Call) {
      row = await UserCallService.findOneBy({
        query: query,
        select: {
          _id: true,
          userId: true,
          isVerified: true,
          isAddedByAdmin: true,
        },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
      if (!isVerified && row?.isAddedByAdmin) {
        const allowUnverifiedAdminPhoneNotifications: boolean =
          await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications();
        isUsableUnverified = isPhoneNotificationMethodUsableForDelivery({
          isVerified: false,
          isAddedByAdmin: true,
          allowUnverifiedAdminPhoneNotifications,
        });
      }
    } else if (data.methodType === ReadinessMethodType.Push) {
      row = await UserPushService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.WhatsApp) {
      row = await UserWhatsAppService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.Telegram) {
      row = await UserTelegramService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.Slack) {
      row = await UserSlackService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.MicrosoftTeams) {
      row = await UserMicrosoftTeamsService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.Mattermost) {
      row = await UserMattermostService.findOneBy({
        query: query,
        select: { _id: true, userId: true, isVerified: true },
        props: props,
      });
      isVerified = Boolean(row?.isVerified);
    } else if (data.methodType === ReadinessMethodType.Webhook) {
      row = await UserWebhookService.findOneBy({
        query: query,
        select: { _id: true, userId: true },
        props: props,
      });
      isVerified = Boolean(row);
    } else {
      throw new BadDataException(
        `${data.methodType} is not a notification method`,
      );
    }

    if (!row || !row.userId) {
      throw new BadDataException("Notification method not found");
    }

    return {
      methodType: data.methodType,
      methodId: data.methodId,
      userId: row.userId,
      isVerified: isVerified,
      ...(isUsableUnverified ? { isUsableUnverified: true } : {}),
    };
  }

  /**
   * The foreign key a rule uses to point at a method of this channel. One
   * lookup table rather than seven inline comparisons, so a rule can never be
   * tested against the wrong column — which would report a WhatsApp rule as
   * surviving the deletion of the SMS number it does not use, or worse, the
   * reverse.
   */
  private getRuleMethodId(
    rule: Model,
    methodType: ReadinessMethodType,
  ): ObjectID | undefined {
    if (methodType === ReadinessMethodType.Email) {
      return rule.userEmailId;
    }

    if (methodType === ReadinessMethodType.SMS) {
      return rule.userSmsId;
    }

    if (methodType === ReadinessMethodType.Call) {
      return rule.userCallId;
    }

    if (methodType === ReadinessMethodType.Push) {
      return rule.userPushId;
    }

    if (methodType === ReadinessMethodType.WhatsApp) {
      return rule.userWhatsAppId;
    }

    if (methodType === ReadinessMethodType.Telegram) {
      return rule.userTelegramId;
    }

    if (methodType === ReadinessMethodType.Slack) {
      return rule.userSlackId;
    }

    if (methodType === ReadinessMethodType.MicrosoftTeams) {
      return rule.userMicrosoftTeamsId;
    }

    if (methodType === ReadinessMethodType.Mattermost) {
      return rule.userMattermostId;
    }

    if (methodType === ReadinessMethodType.Webhook) {
      return rule.userWebhookId;
    }

    return undefined;
  }

  /**
   * The before/after picture both entry points share.
   *
   * Deliberately shaped as "read every rule this user has, then ask a predicate
   * which of them go" rather than "count the rules that go". Coverage is a
   * property of what is LEFT, so the rules that survive are as load-bearing as
   * the ones that do not: a cell with two rules on two methods loses nothing
   * when one of them goes, and the only way to know that is to have read both.
   */
  private async computeDeletionImpact(data: {
    projectId: ObjectID;
    userId: ObjectID;
    isBeingDeleted: (rule: Model) => boolean;
    deletedMethod: DeletedNotificationMethod | undefined;
  }): Promise<NotificationDeletionImpact> {
    const cellStates: Map<string, DeletionCellState> = new Map<
      string,
      DeletionCellState
    >();
    const handoffStates: Map<NotificationRuleType, DeletionHandoffState> =
      new Map<NotificationRuleType, DeletionHandoffState>();

    let rulesDeletedCount: number = 0;

    type FoldRuleFunction = (rule: Model) => void;

    /*
     * Folded as each page arrives rather than accumulated and folded after.
     * Every rule collapses into one of a few dozen cells, so holding the rows
     * would mean carrying the whole table in memory to produce a map orders of
     * magnitude smaller — and the one project where that matters is exactly the
     * project where this read takes more than one page.
     */
    const foldRule: FoldRuleFunction = (rule: Model): void => {
      const isDeleted: boolean = data.isBeingDeleted(rule);

      if (isDeleted) {
        rulesDeletedCount++;
      }

      /*
       * `isOptOut === true`, never `=== false`. The column is nullable and was
       * added long after these rows started existing, so it is NULL on every
       * rule in every existing install; testing for false would classify all of
       * them as neither rules nor opt-outs and report a fully configured user
       * as having nothing to lose. This is the exact dual of the predicate
       * readiness folds with, and it has to stay that way.
       */
      const isOptOut: boolean = rule.isOptOut === true;

      const scope: PagingRuleTypeScope | undefined =
        PAGING_RULE_TYPE_SCOPES.find(
          (candidate: PagingRuleTypeScope): boolean => {
            return candidate.ruleType === rule.ruleType;
          },
        );

      if (scope) {
        const severityId: ObjectID | undefined = rule[scope.severityColumn];

        /*
         * A severity-scoped rule with a NULL severity matches no page at
         * runtime, so it covers no cell and losing it costs nothing. Counting
         * it would promise coverage that never existed.
         */
        if (!severityId) {
          return;
        }

        const key: string = `${scope.ruleType}|${severityId.toString()}`;

        const state: DeletionCellState = cellStates.get(key) || {
          ruleType: scope.ruleType,
          severityKind: scope.severityKind,
          severityId: severityId.toString(),
          rulesBefore: 0,
          rulesRemoved: 0,
          hasOptOut: false,
        };

        if (isOptOut) {
          /*
           * Only a SURVIVING opt-out makes the silence deliberate. Deleting the
           * opt-out along with the last rule leaves neither, and that cell is a
           * real gap however it was created.
           */
          if (!isDeleted) {
            state.hasOptOut = true;
          }
        } else {
          state.rulesBefore++;

          if (isDeleted) {
            state.rulesRemoved++;
          }
        }

        cellStates.set(key, state);

        return;
      }

      const handoffType: NotificationRuleType | undefined =
        HANDOFF_RULE_TYPES.find((candidate: NotificationRuleType): boolean => {
          return candidate === rule.ruleType;
        });

      if (!handoffType) {
        // Not a rule type anything pages on. It covers nothing, so it loses nothing.
        return;
      }

      const handoffState: DeletionHandoffState = handoffStates.get(
        handoffType,
      ) || {
        rulesBefore: 0,
        rulesRemoved: 0,
        hasOptOut: false,
      };

      if (isOptOut) {
        if (!isDeleted) {
          handoffState.hasOptOut = true;
        }
      } else {
        handoffState.rulesBefore++;

        if (isDeleted) {
          handoffState.rulesRemoved++;
        }
      }

      handoffStates.set(handoffType, handoffState);
    };

    const isTruncated: boolean = await this.readEveryNotificationRuleForUser({
      projectId: data.projectId,
      userId: data.userId,
      consume: (rows: Array<Model>): void => {
        for (const rule of rows) {
          foldRule(rule);
        }
      },
    });

    const lostCells: Array<DeletionCellState> = Array.from(
      cellStates.values(),
    ).filter((state: DeletionCellState): boolean => {
      return (
        state.rulesBefore > 0 &&
        state.rulesRemoved === state.rulesBefore &&
        !state.hasOptOut
      );
    });

    const handoffNotificationsLost: Array<NotificationRuleType> =
      HANDOFF_RULE_TYPES.filter((ruleType: NotificationRuleType): boolean => {
        const state: DeletionHandoffState | undefined =
          handoffStates.get(ruleType);

        return Boolean(
          state &&
            state.rulesBefore > 0 &&
            state.rulesRemoved === state.rulesBefore &&
            !state.hasOptOut,
        );
      });

    /*
     * Severity names are read only when something was actually lost. The common
     * case for this call is "nothing you care about goes", and that case should
     * not cost two extra round trips to name cells nobody will be shown.
     */
    const severityNames: Map<string, DeletionSeverityRef> =
      await this.loadSeverityNamesForCells(data.projectId, lostCells);

    const coverageLost: Array<CoverageLossCell> = this.buildCoverageLossCells(
      lostCells,
      severityNames,
    );

    /*
     * "Is this person on call anywhere" comes from OnCallReadinessService and
     * from nowhere else. getReadinessForUsers rather than getReadinessForUser
     * because the plural form OMITS a user who is not a member of the project
     * instead of throwing for them: somebody being removed from a project is
     * one of the perfectly legitimate reasons their methods are being deleted,
     * and that must produce an honest "unknown" rather than an exception in
     * front of an admin doing housekeeping.
     */
    const readinessList: Array<UserReadiness> =
      await OnCallReadinessService.getReadinessForUsers(
        [data.userId],
        data.projectId,
      );

    const readiness: UserReadiness | undefined = readinessList[0];

    const verifiedMethods: Array<ReadinessMethod> = (
      readiness?.methods || []
    ).filter((method: ReadinessMethod): boolean => {
      return method.isVerified || Boolean(method.isUsableUnverified);
    });

    const remainingVerifiedMethods: Array<ReadinessMethod> = [
      ...verifiedMethods,
    ];

    if (
      data.deletedMethod &&
      (data.deletedMethod.isVerified ||
        Boolean(data.deletedMethod.isUsableUnverified))
    ) {
      /*
       * Readiness returns one entry per method ROW, and removing exactly ONE
       * entry is what makes the count right for a user with two verified SMS
       * numbers who is deleting one of them: the other survives, and so does
       * the entry.
       *
       * Which one goes matters since resolveReachability reads whether each
       * survivor still gets its pages (isUndelivered, #13085): deleting the
       * number that works must leave the one whose pages fail, never the other
       * way round. So the entry is the row's own, matched on methodId. Only
       * when readiness lists no entry with that id - an answer it cached
       * before the row existed - does one of the same CHANNEL go instead: that
       * can only undercount what survives, which over-warns, the direction
       * that is safe here.
       */
      const deletedMethodId: string = data.deletedMethod.methodId
        .toString()
        .toLowerCase();

      let index: number = remainingVerifiedMethods.findIndex(
        (method: ReadinessMethod): boolean => {
          return (
            method.methodType === data.deletedMethod?.methodType &&
            method.methodId?.toString().toLowerCase() === deletedMethodId
          );
        },
      );

      if (index < 0) {
        index = remainingVerifiedMethods.findIndex(
          (method: ReadinessMethod): boolean => {
            return method.methodType === data.deletedMethod?.methodType;
          },
        );
      }

      if (index >= 0) {
        remainingVerifiedMethods.splice(index, 1);
      }
    }

    const reachability: PostDeletionReachability = this.resolveReachability(
      readiness,
      remainingVerifiedMethods,
    );

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        disableOnCallNotificationFallback: true,
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * Read exactly as readiness reads it, including what a missing project row
     * means. Agreeing with the readiness page matters more here than picking
     * the louder default independently would: two surfaces that disagree about
     * whether pages are dropped teach people to trust neither.
     */
    const isFallbackEnabled: boolean =
      !project?.disableOnCallNotificationFallback;

    return {
      projectId: data.projectId,
      userId: data.userId,
      isOnCallResponder: Boolean(readiness && readiness.reachedVia.length > 0),
      reachedVia: readiness?.reachedVia || [],
      rulesDeletedCount: rulesDeletedCount,
      coverageLost: coverageLost,
      handoffNotificationsLost: handoffNotificationsLost,
      reachability: reachability,
      verifiedMethodCountAfterDeletion: remainingVerifiedMethods.length,
      isFallbackEnabled: isFallbackEnabled,
      isTruncated: isTruncated,
      warnings: this.buildDeletionWarnings({
        deletedMethod: data.deletedMethod,
        rulesDeletedCount: rulesDeletedCount,
        readiness: readiness,
        reachability: reachability,
        remainingVerifiedMethods: remainingVerifiedMethods,
        coverageLost: coverageLost,
        handoffNotificationsLost: handoffNotificationsLost,
        isFallbackEnabled: isFallbackEnabled,
        isTruncated: isTruncated,
      }),
    };
  }

  /**
   * Every notification rule this user has in this project, one page at a time.
   *
   * Returns whether the read was TRUNCATED rather than throwing or silently
   * stopping. A truncated read here is not symmetric in its consequences:
   * unread rules that would have survived make this over-warn, which costs a
   * moment of an admin's attention, while unread rules that would have been
   * DELETED make it under-warn, which is the whole failure this feature exists
   * to prevent. Either way the caller is told.
   *
   * The sort is `_id` ascending because OFFSET paging over a query with no
   * total order can return one row twice and skip another — and the default
   * sort would be `createdAt DESC`, which is emphatically not unique for a
   * user whose default rules were all written in one transaction.
   */
  private async readEveryNotificationRuleForUser(data: {
    projectId: ObjectID;
    userId: ObjectID;
    consume: (rules: Array<Model>) => void;
  }): Promise<boolean> {
    let skip: number = 0;

    for (let page: number = 0; page < MAX_DELETION_IMPACT_PAGES; page++) {
      const rows: Array<Model> = await this.findBy({
        query: {
          projectId: data.projectId,
          userId: data.userId,
        },
        select: {
          _id: true,
          ruleType: true,
          incidentSeverityId: true,
          alertSeverityId: true,
          isOptOut: true,
          userEmailId: true,
          userSmsId: true,
          userCallId: true,
          userPushId: true,
          userWhatsAppId: true,
          userTelegramId: true,
          userSlackId: true,
          userMicrosoftTeamsId: true,
          userMattermostId: true,
          userWebhookId: true,
          customNotificationChannelId: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        } as Sort<Model>,
        limit: DELETION_IMPACT_PAGE_SIZE,
        skip: skip,
        props: {
          isRoot: true,
        },
      });

      data.consume(rows);

      if (rows.length < DELETION_IMPACT_PAGE_SIZE) {
        return false;
      }

      skip += rows.length;
    }

    logger.error(
      `UserNotificationRuleService stopped reading notification rules for user ${data.userId.toString()} in project ${data.projectId.toString()} after ${MAX_DELETION_IMPACT_PAGES} pages of ${DELETION_IMPACT_PAGE_SIZE} rows. The deletion impact for this user is INCOMPLETE and may understate what the deletion removes.`,
    );

    return true;
  }

  /**
   * Display names for the severities of the cells that are actually lost, in
   * the project's own severity order.
   *
   * Not paged, unlike the rule read: severity lists are a handful of rows per
   * project by construction (they are a UI-managed enumeration, not user data),
   * and LIMIT_PER_PROJECT is three orders of magnitude past any of them.
   */
  private async loadSeverityNamesForCells(
    projectId: ObjectID,
    lostCells: Array<DeletionCellState>,
  ): Promise<Map<string, DeletionSeverityRef>> {
    const severityNames: Map<string, DeletionSeverityRef> = new Map<
      string,
      DeletionSeverityRef
    >();

    const needsIncident: boolean = lostCells.some(
      (cell: DeletionCellState): boolean => {
        return cell.severityKind === SeverityKind.Incident;
      },
    );

    const needsAlert: boolean = lostCells.some(
      (cell: DeletionCellState): boolean => {
        return cell.severityKind === SeverityKind.Alert;
      },
    );

    if (needsIncident) {
      const incidentSeverities: Array<IncidentSeverity> =
        await IncidentSeverityService.findBy({
          query: {
            projectId: projectId,
          },
          select: {
            _id: true,
            name: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      incidentSeverities.forEach(
        (severity: IncidentSeverity, index: number): void => {
          if (!severity.id) {
            return;
          }

          severityNames.set(
            this.severityNameKey(SeverityKind.Incident, severity.id.toString()),
            {
              name: severity.name || "Unnamed Severity",
              rank: index,
            },
          );
        },
      );
    }

    if (needsAlert) {
      const alertSeverities: Array<AlertSeverity> =
        await AlertSeverityService.findBy({
          query: {
            projectId: projectId,
          },
          select: {
            _id: true,
            name: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      alertSeverities.forEach(
        (severity: AlertSeverity, index: number): void => {
          if (!severity.id) {
            return;
          }

          severityNames.set(
            this.severityNameKey(SeverityKind.Alert, severity.id.toString()),
            {
              name: severity.name || "Unnamed Severity",
              rank: index,
            },
          );
        },
      );
    }

    return severityNames;
  }

  private severityNameKey(kind: SeverityKind, severityId: string): string {
    /*
     * Keyed by KIND as well as by id. Incident and alert severities are
     * different tables with independently generated ids, and a map keyed on the
     * id alone would let one name a cell of the other kind if the two ever
     * collided — a one-in-a-uuid event that would be indistinguishable from a
     * mislabelled warning if it happened.
     */
    return `${kind}|${severityId}`;
  }

  private buildCoverageLossCells(
    lostCells: Array<DeletionCellState>,
    severityNames: Map<string, DeletionSeverityRef>,
  ): Array<CoverageLossCell> {
    const ordered: Array<DeletionCellState> = [...lostCells].sort(
      (a: DeletionCellState, b: DeletionCellState): number => {
        const ruleTypeDifference: number =
          this.pagingRuleTypeRank(a.ruleType) -
          this.pagingRuleTypeRank(b.ruleType);

        if (ruleTypeDifference !== 0) {
          return ruleTypeDifference;
        }

        /*
         * Severity order, not alphabetical. "Sev1, Sev2, Sev3" happens to sort
         * both ways; "Critical, High, Low" does not, and a warning that lists
         * severities in an order the user has never seen them in reads as a
         * different set of severities.
         */
        return (
          this.severityRank(a, severityNames) -
          this.severityRank(b, severityNames)
        );
      },
    );

    return ordered.map((cell: DeletionCellState): CoverageLossCell => {
      const ref: DeletionSeverityRef | undefined = severityNames.get(
        this.severityNameKey(cell.severityKind, cell.severityId),
      );

      return {
        ruleType: cell.ruleType,
        severityId: new ObjectID(cell.severityId),
        severityName: ref?.name,
        rulesRemoved: cell.rulesRemoved,
      };
    });
  }

  private pagingRuleTypeRank(ruleType: NotificationRuleType): number {
    const index: number = PAGING_RULE_TYPE_SCOPES.findIndex(
      (scope: PagingRuleTypeScope): boolean => {
        return scope.ruleType === ruleType;
      },
    );

    return index < 0 ? PAGING_RULE_TYPE_SCOPES.length : index;
  }

  private severityRank(
    cell: DeletionCellState,
    severityNames: Map<string, DeletionSeverityRef>,
  ): number {
    const ref: DeletionSeverityRef | undefined = severityNames.get(
      this.severityNameKey(cell.severityKind, cell.severityId),
    );

    /*
     * A severity we could not name sorts last rather than first. It is the one
     * entry whose sentence will read "this severity", and burying it under the
     * ones that read properly costs nothing; leading with it looks like a bug.
     */
    return ref ? ref.rank : Number.MAX_SAFE_INTEGER;
  }

  private resolveReachability(
    readiness: UserReadiness | undefined,
    remainingVerifiedMethods: Array<ReadinessMethod>,
  ): PostDeletionReachability {
    if (!readiness) {
      return PostDeletionReachability.Unknown;
    }

    /*
     * Checked first, and it is not merely a nicety of wording. Readiness says
     * NotReachable when the user has no USABLE method — which includes the case
     * where every verified method they own is on a channel the project has
     * switched off — so this branch is also what keeps the branches below from
     * promising "still reachable" on the strength of a verified method that
     * nothing can send on.
     */
    if (readiness.status === ReadinessStatus.NotReachable) {
      return PostDeletionReachability.AlreadyNotReachable;
    }

    if (remainingVerifiedMethods.length === 0) {
      return PostDeletionReachability.NotReachable;
    }

    /*
     * A number or an email address whose last pages were not delivered
     * reaches nobody, as readiness marks it (isUndelivered, #12946, #13086) -
     * its verdict, never worked out again here (#13085). Pages are still sent
     * to it, but with only such methods left nothing is known to reach this
     * user: deleting their email beside one said they were still reachable,
     * and warned of nothing.
     */
    const isAnyLeftDelivered: boolean = remainingVerifiedMethods.some(
      (method: ReadinessMethod): boolean => {
        return method.isUndelivered !== true;
      },
    );

    if (!isAnyLeftDelivered) {
      return PostDeletionReachability.NotReachable;
    }

    const unswitchableChannels: Array<string> = channelsWithNoProjectSwitch();

    const hasUnswitchableChannel: boolean = remainingVerifiedMethods.some(
      (method: ReadinessMethod): boolean => {
        return unswitchableChannels.includes(method.methodType);
      },
    );

    if (hasUnswitchableChannel) {
      return PostDeletionReachability.Reachable;
    }

    return PostDeletionReachability.DependsOnProjectSettings;
  }

  /**
   * The sentences a human reads in the confirmation dialog, most consequential
   * first.
   *
   * Every line names a specific thing that is lost AND what happens because of
   * it, which is the same contract OnCallReadinessService.buildReasons keeps
   * and for the same reason: "no rule for Sev4" is a shrug, "no rule for Sev4,
   * and those pages are dropped" is a decision. Nothing here says "are you
   * sure?" — the caller owns the question, and this owns the facts it is asked
   * about.
   */
  private buildDeletionWarnings(data: {
    deletedMethod: DeletedNotificationMethod | undefined;
    rulesDeletedCount: number;
    readiness: UserReadiness | undefined;
    reachability: PostDeletionReachability;
    remainingVerifiedMethods: Array<ReadinessMethod>;
    coverageLost: Array<CoverageLossCell>;
    handoffNotificationsLost: Array<NotificationRuleType>;
    isFallbackEnabled: boolean;
    isTruncated: boolean;
  }): Array<string> {
    const warnings: Array<string> = [];

    /*
     * The cascade goes first because it is the part nobody clicked. Everything
     * below is a consequence of it, and a list that started with the
     * consequences would read as though the notification rules were being
     * deleted for no reason at all.
     */
    if (data.deletedMethod && data.rulesDeletedCount > 0) {
      warnings.push(
        `Deleting this ${data.deletedMethod.methodType} notification method also deletes ${data.rulesDeletedCount} notification ${data.rulesDeletedCount === 1 ? "rule" : "rules"} that use it - a notification rule cannot outlive the method it sends on.`,
      );
    }

    if (
      data.reachability === PostDeletionReachability.NotReachable &&
      data.remainingVerifiedMethods.length === 0
    ) {
      warnings.push(
        "This is the last verified notification method on this account - after it there is nothing left to page this user on, and the on-call fallback has nothing to fall back to either.",
      );
    }

    /*
     * Verified methods are left, and every one of them is a number or an
     * email address whose last pages were not delivered (#13085, #13086):
     * "the last verified method" would not be true, and saying nothing would
     * be the false green this preview is for.
     */
    if (
      data.reachability === PostDeletionReachability.NotReachable &&
      data.remainingVerifiedMethods.length > 0
    ) {
      warnings.push(
        "After this, the only verified methods left on this account are ones whose last pages were not delivered - nothing left is known to reach this user, and the on-call fallback can only fall back to those.",
      );
    }

    if (!data.readiness) {
      warnings.push(
        "Whether this user is on call could not be determined - they may no longer be a member of this project.",
      );
    } else if (data.readiness.reachedVia.length > 0) {
      const sources: Array<string> = data.readiness.reachedVia.map(
        (source: ResponderSource): string => {
          return responderSourceProse(source);
        },
      );

      warnings.push(
        `This user is on call in this project (${sources.join(", ")}), so anything lost here is a page that does not arrive.`,
      );
    } else {
      /*
       * Said out loud rather than left as silence. "Not on call" is the one
       * answer that makes this whole dialog safe to click through, and an admin
       * who has to infer it from the absence of a warning will infer it wrongly
       * at least once.
       */
      warnings.push(
        "This user is not on any on-call policy right now, so nothing here can cost a page today - it will if they are ever added to one.",
      );
    }

    for (const scope of PAGING_RULE_TYPE_SCOPES) {
      const severityNames: Array<string> = data.coverageLost
        .filter((cell: CoverageLossCell): boolean => {
          return cell.ruleType === scope.ruleType;
        })
        .map((cell: CoverageLossCell): string => {
          return cell.severityName || "this severity";
        });

      if (severityNames.length === 0) {
        continue;
      }

      /*
       * One sentence per rule type listing its severities, not one per cell. A
       * user deleting a method that carried all their default rules would
       * otherwise be handed one line per (rule type x severity) — sixteen
       * near-identical sentences that nobody reads to the end of.
       */
      const subject: string = `After this, no rule covers ${severityNames.join(", ")} ${scope.subjectNoun}`;

      if (data.isFallbackEnabled) {
        warnings.push(
          `${subject} - those pages fall back to whatever this user has verified, which is not what they configured`,
        );
      } else {
        warnings.push(
          `${subject} - those pages are dropped, because on-call fallback is disabled for this project`,
        );
      }
    }

    if (
      data.handoffNotificationsLost.includes(
        NotificationRuleType.WHEN_USER_GOES_ON_CALL,
      )
    ) {
      warnings.push("This user will no longer be told when they go on call.");
    }

    if (
      data.handoffNotificationsLost.includes(
        NotificationRuleType.WHEN_USER_GOES_OFF_CALL,
      )
    ) {
      warnings.push("This user will no longer be told when they go off call.");
    }

    if (data.reachability === PostDeletionReachability.AlreadyNotReachable) {
      warnings.push(
        "This user already has no usable notification method, so nothing can page them today either - this deletion is not what breaks it.",
      );
    }

    if (
      data.reachability === PostDeletionReachability.DependsOnProjectSettings
    ) {
      const channels: Array<string> = [];

      for (const method of data.remainingVerifiedMethods) {
        if (!channels.includes(method.methodType)) {
          channels.push(method.methodType);
        }
      }

      warnings.push(
        `Every verified method left on this account is on a channel the project can switch off (${channels.join(", ")}) - check On-Call > Readiness to confirm this user can still be paged.`,
      );
    }

    if (data.isTruncated) {
      warnings.push(
        "This preview is incomplete - there are more notification rules on this account than it could read, so the real loss may be larger than what is listed here.",
      );
    }

    return warnings;
  }
}
export default new Service();
