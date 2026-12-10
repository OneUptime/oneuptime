import Reseller from "../../Models/DatabaseModels/Reseller";
import ResellerPlan from "../../Models/DatabaseModels/ResellerPlan";
import { StatementContext } from "../Utils/Database/StatementOutcome";
import {
  IsBillingEnabled,
  NotificationSlackWebhookOnCreateProject,
  NotificationSlackWebhookOnDeleteProject,
  NotificationSlackWebhookOnSubscriptionUpdate,
  getAllEnvVars,
} from "../EnvironmentConfig";
import { MeteredPlanUtil } from "../Types/Billing/MeteredPlan/AllMeteredPlans";
import PayAsYouGoBillingService from "./PayAsYouGoBillingService";
import CloudMarketplace from "../../Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus, {
  MarketplaceSubscriptionStatusUtil,
} from "../../Types/Marketplace/MarketplaceSubscriptionStatus";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import NameTakenBy from "../Utils/Database/NameTakenBy";
import UpdateBy from "../Types/Database/UpdateBy";
import logger, { LogAttributes } from "../Utils/Logger";
import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../Enterprise/EnterpriseFeature";
import type {
  ProjectBillingHooks,
  ProjectBillingState,
} from "../Enterprise/EnterpriseServerModule";
import Errors from "../Utils/Errors";
import ProductAnalytics from "../Utils/ProductAnalytics";
import MarketingEventUtil, {
  utmAnalyticsProperties,
} from "../Utils/Marketing/MarketingEventUtil";
import { MarketingEventType } from "../../Types/Marketing/MarketingEvent";
import {
  UtmPropertyKeys,
  UtmUrlPropertyKey,
} from "../../Types/Marketing/Attribution";
import SessionReplayGateCacheStore from "../Utils/SessionReplay/SessionReplayGateCacheStore";
import AccessTokenService from "./AccessTokenService";
import type AuditLogServiceType from "./AuditLogService";
import PlanDowngradeOwnerNotice from "../Utils/Billing/PlanDowngradeOwnerNotice";
import BillingService from "./BillingService";
import BillingInvoiceService, {
  VoidOpenInvoicesResult,
} from "./BillingInvoiceService";
import {
  ExtendTrialFailedInvoice,
  ExtendTrialResult,
} from "../../Types/Billing/ExtendTrialResult";
import DatabaseService from "./DatabaseService";
import ProjectReferencesService from "./ProjectReferencesService";
import DeletedProjectService from "./DeletedProjectService";
import IncidentSeverityService from "./IncidentSeverityService";
import IncidentStateService from "./IncidentStateService";
import IncidentPostmortemStatusService from "./IncidentPostmortemStatusService";
import SecurityCaseDefaultValues from "../Utils/SecurityCase/SecurityCaseDefaultValues";
import SecuritySourceDefaultValues from "../Utils/SecurityEvent/SecuritySourceDefaultValues";
import IncidentRoleService from "./IncidentRoleService";
import MailService from "./MailService";
import MonitorStatusService from "./MonitorStatusService";
import NetworkDeviceRoleService from "./NetworkDeviceRoleService";
import NetworkSiteTypeService from "./NetworkSiteTypeService";
import NotificationService from "./NotificationService";
import AIBillingService from "./AIBillingService";
import PromoCodeService from "./PromoCodeService";
import ResellerService from "./ResellerService";
import ScheduledMaintenanceStateService from "./ScheduledMaintenanceStateService";
import TeamMemberService from "./TeamMemberService";
import TeamPermissionService from "./TeamPermissionService";
import TeamService from "./TeamService";
import UserNotificationRuleService from "./UserNotificationRuleService";
import UserNotificationSettingService from "./UserNotificationSettingService";
import UserOnCallShiftReminderService from "./UserOnCallShiftReminderService";
import UserService from "./UserService";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../Types/Billing/SubscriptionStatus";
import ProjectBalanceType from "../../Types/Billing/ProjectBalanceType";
import BalanceAdjustmentType from "../../Types/Billing/BalanceAdjustmentType";
import {
  Black,
  Green,
  Moroon500,
  Purple500,
  Red,
  Yellow,
  Yellow500,
} from "../../Types/BrandColors";
import Color from "../../Types/Color";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import OneUptimeDate from "../../Types/Date";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import BadDataException from "../../Types/Exception/BadDataException";
import ProjectGoneException from "../../Types/Exception/ProjectGoneException";
import {
  getAdjustmentTooLargeMessage,
  getDeductMoreThanBalanceMessage,
  getProjectGoneMessage,
  getUnknownBalanceTypeMessage,
  getUnknownPlanMessage,
  ProjectBillingRefusals,
} from "../../Types/Billing/ProjectBillingRefusals";
import {
  getCallVoice,
  getCallVoiceError,
  toStoredCallVoice,
} from "../../Types/Call/CallVoice";
import ProjectCallVoice from "../../Types/Call/ProjectCallVoice";
import GlobalConfigService from "./GlobalConfigService";
import NameTakenException from "../../Types/Exception/NameTakenException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../Utils/Realtime/RealtimeAccessChanges";
import IncidentOnCallPolicyRequirementReader from "../Utils/Incident/IncidentOnCallPolicyRequirementReader";
import ProjectSsoProviderStanding from "../Utils/ProjectSsoProviderStanding";
import SsoRequirementChanges from "../Utils/SsoRequirementChanges";
import ProjectsServedAgain from "../Utils/Probe/ProjectsServedAgain";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import { CREATED_BY_USER_KEYS } from "../Utils/Database/CreatedByUser";
import Permission from "../../Types/Permission";
import DataResidencyUtil from "../../Utils/Project/DataResidency";
import ProjectAiDailyLimits, {
  PROJECT_AI_DAILY_LIMIT_REACHED_AT_COLUMNS,
  PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN,
  PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN,
  ProjectAiDailyLimit,
  ProjectAiDailyLimitColumn,
  ProjectAiDailyLimitReachedAtColumn,
} from "../../Types/AI/ProjectAiDailyLimits";
import ProjectAiRunLimits, {
  PROJECT_AI_RUN_LIMIT_COLUMNS,
  ProjectAiRunLimitColumn,
} from "../../Types/AI/ProjectAiRunLimits";
import { AiContextOwner, getAiContextProblem } from "../../Types/AI/AiContext";
import {
  getDiscoveredDeviceRetentionProblem,
  toDiscoveredDeviceRetentionInDays,
} from "../../Types/NetworkDevice/DiscoveredDeviceRetention";
import {
  KEEP_EVERY_RESOLVED_RECORD,
  ResolvedRecordKind,
  ResolvedRecordRetentionServerLimits,
  getKeptPostmortemStatusIdsProblem,
  getResolvedRecordRetentionProblem,
  readKeptPostmortemStatusIds,
  toResolvedRecordRetentionInDays,
} from "../../Types/Retention/ResolvedRecordRetention";
import ResolvedRecordRetention from "../Utils/Retention/ResolvedRecordRetention";
import { NetworkTopologyLayoutUtil } from "../../Types/NetworkDevice/NetworkTopologyLayout";
import { DefaultTableColumnsUtil } from "../../Types/Table/DefaultTableColumns";
import {
  getPagingLadderDefaultProblem,
  readPagingLadderDefault,
  toPagingLadderDefaultJSON,
} from "../../Types/NotificationRule/PagingLadderDefault";
import { coerceNumericColumnValue } from "../../Types/Database/NumericColumnValue";
import {
  AUDIT_LOG_DEFAULT_RETENTION_IN_DAYS,
  AUDIT_LOG_MIN_RETENTION_IN_DAYS,
  getAuditLogRetentionError,
  readAuditLogRetentionInDays,
} from "../../Types/AuditLog/AuditLogRetention";
import { getRiskCaseThresholdError } from "../../Utils/SecurityCase/SecurityEntityRiskScore";
import {
  getSecurityAutomaticResponseHourlyLimitError,
  readSecurityAutomaticResponseHourlyLimit,
} from "../../Types/SecurityAutomaticResponse/SecurityAutomaticResponsePolicy";
import {
  getTrustedProxyListError,
  readTrustedProxyList,
} from "../../Utils/SecurityEvent/ClientAddressTrust";
import {
  MAX_ACCESS_LOG_FORMAT_LENGTH,
  getAccessLogFormatError,
} from "../../Utils/SecurityEvent/LogParsers/AccessLogFormat";
import NumberPrefixUtil, {
  NUMBER_PREFIX_COLUMNS,
  NumberPrefixColumn,
} from "../../Utils/Project/NumberPrefix";
import NextNumberUtil, {
  NUMBERED_RECORD_KINDS,
  NumberedRecordKind,
  NumberedRecordKindInfo,
  NumbersStartAtColumn,
  RecordNumbering,
} from "../../Utils/Project/NextNumber";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentPostmortemStatus from "../../Models/DatabaseModels/IncidentPostmortemStatus";
import {
  DEFAULT_POSTMORTEM_STATUSES,
  DefaultPostmortemStatus,
} from "../../Utils/Incident/PostmortemStatus";
import IncidentRole from "../../Models/DatabaseModels/IncidentRole";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import NetworkSiteType from "../../Models/DatabaseModels/NetworkSiteType";
import DefaultNetworkSiteType from "../../Types/NetworkSite/DefaultNetworkSiteType";
import NetworkDeviceRole from "../../Models/DatabaseModels/NetworkDeviceRole";
import {
  DEFAULT_NETWORK_DEVICE_ROLES,
  DefaultNetworkDeviceRole,
} from "../../Types/NetworkDevice/DefaultNetworkDeviceRole";
import {
  DefaultNetworkSiteTypeCreationOrder,
  DefaultNetworkSiteTypeParent,
} from "../../Types/NetworkSite/DefaultNetworkSiteTypeHierarchy";
import Model from "../../Models/DatabaseModels/Project";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PromoCode from "../../Models/DatabaseModels/PromoCode";
import ScheduledMaintenanceState from "../../Models/DatabaseModels/ScheduledMaintenanceState";
import Team from "../../Models/DatabaseModels/Team";
import Label from "../../Models/DatabaseModels/Label";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import TeamPermission from "../../Models/DatabaseModels/TeamPermission";
import User from "../../Models/DatabaseModels/User";
import Select from "../Types/Database/Select";
import CallerPermission from "../Utils/Permission/CallerPermission";
import { TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS } from "../../Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  SECURITY_CASE_AI_CONTAINMENT_AREAS,
  SECURITY_CASE_AI_MODE_COLUMNS,
  SECURITY_CASE_AI_ON_ITS_OWN_REFUSED_MESSAGE,
  SECURITY_CASE_AI_STAMPS_COLUMN,
  SecurityCaseAiArea,
  SecurityCaseAiMode,
  SecurityCaseAiOnItsOwnStamps,
  readSecurityCaseAiOnItsOwnStamps,
} from "../../Types/SecurityCase/SecurityCaseAi";
import {
  SECURITY_CASE_AI_HOLD_MINUTES_MAX,
  SECURITY_CASE_AI_HOLD_MINUTES_MIN,
} from "../../Types/SecurityCase/SecurityCaseAiHold";
import SecurityCasePriority from "../../Models/DatabaseModels/SecurityCasePriority";
import SecurityCasePriorities from "../../Utils/SecurityCase/SecurityCasePriorities";
import TeamPermissionHolders, {
  TeamMembershipRow,
  TeamPermissionRow,
} from "../Utils/Permission/TeamPermissionHolders";
import Query from "../Types/Database/Query";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import AlertSeverityService from "./AlertSeverityService";
import AlertState from "../../Models/DatabaseModels/AlertState";
import AlertStateService from "./AlertStateService";
import OperatorSlackNotice from "../Utils/OperatorSlackNotice";
import URL from "../../Types/API/URL";
import EmptyResponseData from "../../Types/API/EmptyResponse";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import Exception from "../../Types/Exception/Exception";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import DatabaseConfig from "../DatabaseConfig";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PositiveNumber from "../../Types/PositiveNumber";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import GlobalCache from "../Infrastructure/GlobalCache";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import Redis from "../Infrastructure/Redis";
import ActiveMonitorLimitUtil from "../../Types/Monitor/ActiveMonitorLimit";
import AiFirstResponder from "../Utils/AI/FirstResponder/AiFirstResponder";
import PublicNoteApprovalPolicy from "../Utils/Notes/PublicNoteApprovalPolicy";
import IncomingRequestSecretPolicy from "../Utils/Monitor/IncomingRequestSecretPolicy";
import IncomingRequestSecretService, {
  NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE,
  NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE,
} from "./IncomingRequestSecretService";
import TelemetryIngestionBudgetSettings from "../Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestAttributionSettings from "../Utils/Telemetry/TelemetryIngestAttributionSettings";
import TelemetryIngestionBudgetValidation, {
  isTelemetryIngestionBudgetProjectColumnTouched,
  isTelemetryIngestionBudgetProjectShareColumnTouched,
} from "../Utils/Telemetry/TelemetryIngestionBudgetValidation";
import TelemetryRetentionLimits, {
  isProjectTelemetryRetentionColumnTouched,
} from "../Utils/Telemetry/TelemetryRetentionLimits";
import OTelIngestService from "./OpenTelemetryIngestService";
import { HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS } from "../../Types/Telemetry/TelemetryRetentionConfig";
import { TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES } from "../../Types/Telemetry/TelemetryIngestionBudget";
import {
  CallMessageTemplateProblem,
  describeCallMessageTemplateProblem,
  getCallMessageTemplateProblem,
  toStoredCallMessageTemplate,
} from "../../Utils/Call/OnCallPageCallMessage";
import {
  getNewProjectWelcomeChecklistState,
  toWelcomeChecklistStateJSON,
} from "../../Types/WelcomeChecklist/WelcomeChecklistState";
import { IsNull, Repository, UpdateResult } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";

export interface CurrentPlan {
  plan: PlanType | null;
  isSubscriptionUnpaid: boolean;
  /*
   * How many active monitors the project's own plan includes, when it caps
   * them: a plan bought from a reseller (Project.activeMonitorsLimit). Left
   * out when it does not. Read and cached with the plan, as it is a part of
   * it; ActiveMonitorLimit (Utils/Billing) holds creates to it.
   */
  activeMonitorsLimit?: number | undefined;
}

/*
 * What a project asks of the people who open it at sign-in, as kept for a
 * minute per server: whether they must have signed in with SSO, and the
 * one provider (its id) that sign-in must come from, or null for any.
 */
interface ProjectSignInRule {
  requireSsoForLogin: boolean;
  requireSsoWithSsoProviderId: string | null;
}

export interface ProjectBalanceAdjustmentResult {
  previousBalanceInUSDCents: number;
  newBalanceInUSDCents: number;
}

/*
 * Why a write of the postmortem statuses that keep an incident is refused
 * when one of them is not the project's (issue #6945): one of another
 * project, or none at all, gets the same answer.
 */
export const KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE: string =
  "One of the postmortem statuses that keep an incident is not one of this project's. Pick them from the project's own postmortem statuses.";

// The project columns that hold a prepaid balance, in cents.
export type ProjectBalanceColumnName =
  | "smsOrCallCurrentBalanceInUSDCents"
  | "aiCurrentBalanceInUSDCents";

/*
 * Ceiling on a single manual adjustment. Staff type dollars and the column
 * stores cents, so the classic slip is a factor of 100 - this turns that into
 * a rejected form instead of a five-figure credit nobody notices until the
 * month closes. Larger corrections are still possible, just not in one click.
 */
export const MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS: number = 10_000 * 100;

/*
 * The per-feature AI switches a new project starts with ON (see
 * applyNewProjectAiDefaults). Every boolean AI feature switch on Project
 * belongs here except:
 *
 *   - switches whose column already defaults to true (Enable AI, and the
 *     five read-only telemetry insight switches — enableProfileInsights,
 *     enableTraceInsights, enableExceptionInsights, enableLogInsights,
 *     enableMetricInsights — which are on by default for both existing and
 *     new projects so every product's AI → Insights inbox works out of the
 *     box without granting write access);
 *   - automatic fixing and pull-request switches, which start OFF even for
 *     new projects so opening pull requests or changing infrastructure is
 *     always an explicit opt-in: enableAutomaticIncidentRemediation,
 *     enableAutomaticAlertRemediation, enableInsightFixTasks,
 *     enableAutomaticProfileRemediation, enableAutomaticTraceRemediation,
 *     enableAutomaticExceptionRemediation, enableAutomaticLogRemediation,
 *     and enableAutomaticMetricRemediation.
 *
 * Working on new Data Security issues (enableAutomaticDataSecurityAi,
 * #10364) starts on too: out of the box it analyzes Critical and High
 * issues and proposes everything else for approval - nothing changes
 * without asking unless the change proves it is safe
 * (Types/DataSecurity/DataSecurityAi).
 */
export type NewProjectAiDefaultColumn =
  | "enableAutomaticIncidentInvestigation"
  | "enableAutomaticAlertInvestigation"
  | "enableAutomaticSecurityCaseTriage"
  | "enableAutomaticSecurityCaseResponse"
  | "enableAutomaticPostmortemDraft"
  | "enableAiInsights"
  | "enableAutomaticDataSecurityAi"
  | "autoArchiveNonActionableExceptions";

export const NEW_PROJECT_AI_DEFAULT_COLUMNS: ReadonlyArray<NewProjectAiDefaultColumn> =
  [
    "enableAutomaticIncidentInvestigation",
    "enableAutomaticAlertInvestigation",
    "enableAutomaticSecurityCaseTriage",
    /*
     * Working security cases end to end (#10352): on for a new project,
     * within the recommended limits its columns default to - Case and Code
     * on its own, Edge, Accounts, Hosts and Close asking first
     * (Types/SecurityCase/SecurityCaseAi). A project that existed keeps it
     * off until an owner turns it on.
     */
    "enableAutomaticSecurityCaseResponse",
    "enableAutomaticDataSecurityAi",
    "enableAutomaticPostmortemDraft",
    "enableAiInsights",
    "autoArchiveNonActionableExceptions",
  ];

// The AI switches of a project being created; unset or null means "not said".
export type NewProjectAiDefaults = {
  [column in NewProjectAiDefaultColumn]?: boolean | null | undefined;
};

// The project columns that decide what the audit log records and keeps.
export interface ProjectAuditLogSettings {
  enableAuditLogs: boolean;
  storeSystemEventsInAuditLogs: boolean;
  auditLogsRetentionInDays: number;
}

/*
 * The settings as a project row holds them: a column that was not selected,
 * or predates its default, reads as undefined or null.
 */
export interface StoredProjectAuditLogSettings {
  enableAuditLogs?: boolean | null | undefined;
  storeSystemEventsInAuditLogs?: boolean | null | undefined;
  auditLogsRetentionInDays?: number | null | undefined;
}

// What a new project starts with: the three columns' defaults.
export const DEFAULT_PROJECT_AUDIT_LOG_SETTINGS: Readonly<ProjectAuditLogSettings> =
  {
    enableAuditLogs: false,
    storeSystemEventsInAuditLogs: false,
    auditLogsRetentionInDays: AUDIT_LOG_DEFAULT_RETENTION_IN_DAYS,
  };

/*
 * The narrowest settings there are. A write that widens even these could
 * widen some project's; one that does not can only keep or narrow. No
 * project keeps its entries for less than the shortest retention, whatever
 * it stores (readAuditLogRetentionInDays).
 */
const NARROWEST_AUDIT_LOG_SETTINGS: Readonly<ProjectAuditLogSettings> = {
  enableAuditLogs: false,
  storeSystemEventsInAuditLogs: false,
  auditLogsRetentionInDays: AUDIT_LOG_MIN_RETENTION_IN_DAYS,
};

/*
 * Whether a written switch value turns the switch on. Only false (and a
 * missing value) means off: anything else a database could read as true
 * ("true", 1) counts as on, so an odd value is judged by the license check
 * rather than waved through.
 */
const isSwitchedOn: (value: unknown) => boolean = (value: unknown): boolean => {
  return value !== undefined && value !== null && value !== false;
};

/*
 * Whether writing `requested` over `current` widens audit logging: switches
 * it on, starts recording system events, or keeps entries for longer.
 * Switching off, recording less and shortening retention never widen, and
 * neither does writing the value a project already has. Retentions are
 * compared as the recorder keeps them (readAuditLogRetentionInDays): a
 * project that stores -3 keeps its entries 7 days, so writing 7 over it
 * keeps them no longer, and writing 180 over a stored 500 neither.
 */
export const widensAuditLogging: (
  requested: Record<string, unknown>,
  current: StoredProjectAuditLogSettings,
) => boolean = (
  requested: Record<string, unknown>,
  current: StoredProjectAuditLogSettings,
): boolean => {
  if (
    isSwitchedOn(requested["enableAuditLogs"]) &&
    current.enableAuditLogs !== true
  ) {
    return true;
  }

  if (
    isSwitchedOn(requested["storeSystemEventsInAuditLogs"]) &&
    current.storeSystemEventsInAuditLogs !== true
  ) {
    return true;
  }

  const requestedRetention: unknown = requested["auditLogsRetentionInDays"];

  if (requestedRetention === undefined || requestedRetention === null) {
    return false;
  }

  const requestedDays: number =
    typeof requestedRetention === "number"
      ? requestedRetention
      : Number(requestedRetention);

  // A value that is not a number cannot be judged: treat it as widening.
  if (!Number.isFinite(requestedDays)) {
    return true;
  }

  return (
    readAuditLogRetentionInDays(requestedDays) >
    readAuditLogRetentionInDays(current.auditLogsRetentionInDays)
  );
};

/*
 * How long sendEmailToOwnersAndWait waits for the mail service to take one
 * owner's email. It takes one in a few seconds; a mail service that hangs
 * must not hold a run that waits for each email - the migrate Job - for
 * longer than this.
 */
export const OWNER_EMAIL_TIMEOUT_IN_MS: number = 60 * 1000;

/*
 * How long one server trusts its answer to "has a master admin blocked this
 * project?" (isProjectBlocked) - the longest a block or an unblock takes to
 * reach a server other than the one that wrote it, which drops its own answer
 * at once (onUpdateSuccess).
 */
export const BLOCKED_PROJECT_CACHE_TTL_MS: number = 60_000;

/*
 * How long one server keeps a project's sign-in rule (getRequireSsoForLogin,
 * getRequireSsoWithSsoProviderId): the longest a change of it takes to reach
 * a server that was not told of it (forgetSignInRules).
 */
export const SIGN_IN_RULE_CACHE_TTL_MS: number = 60_000;

/*
 * At most how many projects one statement reads the access rules of
 * (loadAccessRules): someone in more projects than this costs one statement
 * per this many, never one per project.
 */
export const ACCESS_RULES_READ_BATCH_SIZE: number = 1000;

/*
 * Where a project created from a reseller's promo code was bought: the
 * reseller, the plan it sold and the license, as the promo code holds them.
 * OneUptime writes them (onCreatePermitted); no caller may.
 */
export interface ProjectResellerFromPromoCode {
  resellerId?: ObjectID | undefined;
  resellerPlanId?: ObjectID | undefined;
  resellerLicenseId?: string | undefined;
}

// What onBeforeCreate hands the hooks after it: who is creating the project.
export interface ProjectCreateCarryForward {
  // The creator is a master admin, whom the server's Require SSO to Sign In does not hold.
  isCreatorMasterAdmin: boolean;
  // Where it was bought, when it is created from a reseller's promo code.
  resellerFromPromoCode?: ProjectResellerFromPromoCode | undefined;
}

// What onBeforeUpdate hands onUpdateSuccess.
export interface ProjectUpdateCarryForward {
  /*
   * For a write that may serve a project again, the projects it writes that
   * were served before it (ProjectsServedAgain.readServedBefore). Null for
   * any other write.
   */
  projectsServedBefore: Set<string> | null;
}

// A project's case priorities and statuses (#10353), loaded when needed for the same reason.
function loadSecurityCaseValues(): typeof import("../Utils/SecurityCase/SecurityCaseValues").default {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require("../Utils/SecurityCase/SecurityCaseValues").default;
}

/*
 * OneUptime AI responding first to security cases (#10353): loaded when it
 * is needed - its module reads this service, and so do the many modules
 * this one is loaded with.
 */
function loadSecurityCaseAiHold(): typeof import("../Utils/SecurityCase/SecurityCaseAiHold").default {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require("../Utils/SecurityCase/SecurityCaseAiHold").default;
}

export class ProjectService extends ProjectReferencesService<Model> {
  /*
   * Suppresses repeated `lastActive` UPDATEs locally and across API pods.
   * Five minutes of staleness on "last seen" is acceptable; repeated full-hook
   * UPDATEs on the hot Project row are not.
   */
  private static readonly LAST_ACTIVE_THROTTLE_SECONDS: number = 300;
  private static readonly LAST_ACTIVE_THROTTLE_MS: number =
    ProjectService.LAST_ACTIVE_THROTTLE_SECONDS * 1_000;
  private static readonly LAST_ACTIVE_CACHE_NAMESPACE: string =
    "project-last-active";

  private lastActiveCache: InMemoryTTLCache<true> = new InMemoryTTLCache(
    10_000,
  );
  /*
   * Caches each project's sign-in rule - its `requireSsoForLogin` flag and
   * the `requireSsoWithSsoProviderId` it pins (a string id, or null when
   * unset) - so middleware can skip a Postgres findOneById on every
   * authenticated request. Both are one entry, read by one query: neither
   * is ever kept without the other, so a project's pinned provider is never
   * forgotten while the rule that requires it is still remembered. Keyed by
   * the project id in lower case, as every request and every forget names
   * it, whatever case the request wrote it in.
   */
  private signInRuleCache: InMemoryTTLCache<ProjectSignInRule> =
    new InMemoryTTLCache(10_000);

  /*
   * One read of a project's sign-in rule in flight per project: a page fires
   * a burst of requests at once, and a forgotten rule would otherwise turn
   * the burst into as many identical reads. A read is kept only while it is
   * still the project's current one: a forget clears the slot, so a read
   * that was on the wire when the rule changed answers its own callers but
   * never puts the old rule back.
   */
  private signInRuleLookups: Map<string, Promise<ProjectSignInRule>> =
    new Map();
  /*
   * Caches the current billing plan per project. `getCurrentPlan` is hit
   * by `CommonAPI.getDatabaseCommonInteractionProps` on every
   * authenticated request when billing is enabled — without caching,
   * that's one Postgres findOneById per API call to a billable project —
   * and by the API-key and SCIM middleware, which refuse a project's keys
   * and SCIM connections below their plan (PlanCutoffCredentialAccess).
   * Plans change rarely (subscription create / cancel / change), so a
   * 60s staleness window is acceptable. A plan change drops the project's
   * entry on the server that made it (forgetCurrentPlan), so there the
   * new plan applies at once, and everywhere else within the 60 seconds.
   */
  private currentPlanCache: InMemoryTTLCache<CurrentPlan> =
    new InMemoryTTLCache(10_000);

  /*
   * Counts this server's plan changes (forgetCurrentPlan). A plan read that
   * was under way when the plan changed may hold the old plan, so it is
   * returned but not cached: otherwise it would put the old plan back for
   * another minute, after forgetCurrentPlan had dropped it.
   */
  private currentPlanChanges: number = 0;

  /*
   * isProjectBlocked's answers, per server. Read with an explicit `undefined`
   * check: a cached "not blocked" is `false` and must not look like a miss.
   */
  private blockedProjectCache: InMemoryTTLCache<boolean> = new InMemoryTTLCache(
    10_000,
  );

  /*
   * One lookup per project in flight. A status page view fires a burst of
   * requests at once - the page, its overview, its incidents, its images -
   * and without this a cold cache turns the burst into as many identical
   * queries.
   */
  private blockedProjectLookups: Map<string, Promise<boolean>> = new Map();

  /*
   * How long a project's plan is cached on a server: the longest a plan
   * change takes to reach a server that did not make it.
   */
  public static readonly CURRENT_PLAN_CACHE_TTL_MS: number = 60_000;

  public constructor() {
    super(Model);
  }

  public getPlanType(planId: string): PlanType {
    if (!SubscriptionPlan.isValidPlanId(planId, getAllEnvVars())) {
      throw new BadDataException("Plan is invalid.");
    }

    return SubscriptionPlan.getPlanType(planId);
  }

  /*
   * Runs on every create and update that carries dataResidency, before the
   * write. Who may write it is the column's access control (master admins
   * only); this is what they may write: trimmed text, a blank stored as null,
   * and nothing at all on a server without billing, where the label would
   * describe nothing. Clearing is always allowed, so a project that picked up
   * a value before billing was turned off can still be tidied.
   */
  public applyDataResidencyRules(data: { dataResidency?: unknown }): void {
    if (data.dataResidency === undefined) {
      return;
    }

    const dataResidency: string | null = DataResidencyUtil.normalize(
      data.dataResidency,
    );

    if (dataResidency !== null && !IsBillingEnabled) {
      throw new BadDataException(
        "Data residency can only be set when billing is enabled.",
      );
    }

    data.dataResidency = dataResidency;
  }

  /*
   * Runs on every create and update, before the write, for each number
   * prefix the data carries: the prefix is stored trimmed, a blank one as
   * null (numbers then start with "#"), and one that breaks the rules in
   * NumberPrefixUtil - too long, a space or a character Markdown, Slack or
   * HTML would read, a digit at the end that runs into the number - is
   * refused. A prefix the data does not carry is left alone, so an update
   * of anything else never touches the prefixes.
   */
  public applyNumberPrefixRules(
    data: Partial<Record<NumberPrefixColumn, unknown>>,
  ): void {
    const values: Record<string, unknown> = data as Record<string, unknown>;

    for (const info of NUMBER_PREFIX_COLUMNS) {
      if (values[info.column] === undefined) {
        continue;
      }

      values[info.column] = NumberPrefixUtil.normalize(
        values[info.column],
        info.title,
      );
    }
  }

  /*
   * Runs on every create and update, before the write, for each start of
   * numbers the data carries (Utils/Project/NextNumber): null or blank text
   * is stored as null - nothing chosen, the numbers carry on from the
   * highest one used - and anything but a whole number from 1 to
   * 1,000,000,000 is refused, naming the column. A start the data does not
   * carry is left alone, so an update of anything else never touches the
   * starts. Whether a new start is above the highest number used is checked
   * once the caller may make the update (checkNumbersStartAboveHighest): it
   * reads the project's counters.
   */
  public applyNextNumberRules(
    data: Partial<Record<NumbersStartAtColumn, unknown>>,
  ): void {
    const values: Record<string, unknown> = data as Record<string, unknown>;

    for (const info of NUMBERED_RECORD_KINDS) {
      if (values[info.startsAtColumn] === undefined) {
        continue;
      }

      values[info.startsAtColumn] = NextNumberUtil.normalize(
        values[info.startsAtColumn],
        info.title,
      );
    }
  }

  /*
   * Runs on every create and update, before the write, for each of the
   * project's own daily AI limits the data carries (Types/AI/
   * ProjectAiDailyLimits). A blank one is stored as null - no limit, which
   * is what clearing the field in the dashboard means - a typed "200000"
   * as the number it is, and a limit must otherwise be a whole number within
   * its bounds, at least 1: AI is turned off with Enable AI, not with a
   * limit of 0. The spend limit counts only what is billed to AI credits,
   * so on a server without billing it cannot be set (it would limit
   * nothing); clearing it is always allowed.
   */
  public applyAiDailyLimitRules(
    data: Partial<Record<ProjectAiDailyLimitColumn, unknown>>,
  ): void {
    const values: Record<string, unknown> = data as Record<string, unknown>;

    for (const column of [
      PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN,
      PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN,
    ]) {
      if (values[column] === undefined) {
        continue;
      }

      if (
        typeof values[column] === "string" &&
        (values[column] as string).trim().length === 0
      ) {
        values[column] = null;
      }

      values[column] = coerceNumericColumnValue(values[column]);

      const error: string | null = ProjectAiDailyLimits.getWriteError(
        column,
        values[column],
      );

      if (error) {
        throw new BadDataException(error);
      }

      if (
        column === PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN &&
        values[column] !== null &&
        !IsBillingEnabled
      ) {
        throw new BadDataException(
          "The daily AI spend limit counts AI credits, which this server does not bill, so it can only be set where billing is enabled. Use the daily AI token limit instead.",
        );
      }
    }
  }

  /*
   * Runs on every create and update, before the write, for each of the
   * project's own limits on one AI run the data carries (Types/AI/
   * ProjectAiRunLimits): a blank one is stored as null - no cap, or the
   * default time limit, which is what clearing the field in the dashboard
   * means - a typed "50" as the number it is, and a limit must otherwise be
   * a whole number within its bounds.
   */
  public applyAiRunLimitRules(
    data: Partial<Record<ProjectAiRunLimitColumn, unknown>>,
  ): void {
    const values: Record<string, unknown> = data as Record<string, unknown>;

    for (const column of PROJECT_AI_RUN_LIMIT_COLUMNS) {
      if (values[column] === undefined) {
        continue;
      }

      if (
        typeof values[column] === "string" &&
        (values[column] as string).trim().length === 0
      ) {
        values[column] = null;
      }

      values[column] = coerceNumericColumnValue(values[column]);

      const error: string | null = ProjectAiRunLimits.getWriteError(
        column,
        values[column],
      );

      if (error) {
        throw new BadDataException(error);
      }
    }
  }

  /*
   * Runs on every create and update that writes the project's AI context
   * (Types/AI/AiContext): text, or nothing, and no more than
   * PROJECT_AI_CONTEXT_MAX_CHARACTERS - the limit the settings card counts
   * against as it is written. Refused, never cut: a cut would save notes
   * someone never wrote. A blank one is stored as null, as clearing the
   * field means.
   */
  /*
   * The risk threshold a project sets (Security Events > Settings > Risk
   * Scoring): a whole number from 10 to 10000, written as a number. Anything
   * else is refused with the reason, never stored and read as a bound later.
   */
  public applySecurityRiskRules(data: {
    securityRiskCaseThreshold?: unknown;
  }): void {
    if (data.securityRiskCaseThreshold === undefined) {
      return;
    }

    const value: unknown = coerceNumericColumnValue(
      data.securityRiskCaseThreshold,
    );
    const error: string | null = getRiskCaseThresholdError(value);

    if (error) {
      throw new BadDataException(error);
    }

    data.securityRiskCaseThreshold = value;
  }

  /*
   * The hourly limit of automatic blocks a project sets (#10746, Security
   * Events > Playbooks > Automatic Response, under More settings): a whole
   * number from 1 to 500, written as a number. Anything else is refused with
   * the reason, never stored and read as the default later.
   */
  public applySecurityAutomaticResponseLimitRules(data: {
    securityAutomaticResponseMaxBlocksPerHour?: unknown;
  }): void {
    if (data.securityAutomaticResponseMaxBlocksPerHour === undefined) {
      return;
    }

    const value: unknown = coerceNumericColumnValue(
      data.securityAutomaticResponseMaxBlocksPerHour,
    );
    const error: string | null =
      getSecurityAutomaticResponseHourlyLimitError(value);

    if (error) {
      throw new BadDataException(error);
    }

    // The number it is, however it was written.
    data.securityAutomaticResponseMaxBlocksPerHour =
      readSecurityAutomaticResponseHourlyLimit(value);
  }

  /*
   * How long OneUptime AI holds a new security case's alerts while it
   * responds first (#10353, Security Events -> AI -> Settings): a whole
   * number of minutes from 1 to 30, written as a number. Anything else is
   * refused with the reason, never stored and read as a bound later. A
   * create cannot name the priority it holds cases below: a new project
   * has no priorities yet.
   */
  public applySecurityCaseAiHoldRules(
    data: {
      securityCaseAiHoldMinutes?: unknown;
      securityCaseAiHoldBelowPriorityId?: unknown;
    },
    options: { isCreate: boolean },
  ): void {
    if (
      options.isCreate &&
      data.securityCaseAiHoldBelowPriorityId !== undefined &&
      data.securityCaseAiHoldBelowPriorityId !== null
    ) {
      throw new BadDataException(
        "Pick the priority OneUptime AI responds first below once the project has its case priorities.",
      );
    }

    if (data.securityCaseAiHoldMinutes === undefined) {
      return;
    }

    const value: unknown = coerceNumericColumnValue(
      data.securityCaseAiHoldMinutes,
    );

    if (
      typeof value !== "number" ||
      !Number.isInteger(value) ||
      value < SECURITY_CASE_AI_HOLD_MINUTES_MIN ||
      value > SECURITY_CASE_AI_HOLD_MINUTES_MAX
    ) {
      throw new BadDataException(
        `OneUptime AI holds a case's alerts for a whole number of minutes from ${SECURITY_CASE_AI_HOLD_MINUTES_MIN} to ${SECURITY_CASE_AI_HOLD_MINUTES_MAX}.`,
      );
    }

    data.securityCaseAiHoldMinutes = value;
  }

  /*
   * The priority OneUptime AI responds first below (#10353): one of the
   * project's own case priorities, and one still offered - or nothing, for
   * the built-in High. A priority of another project's, or archived, is
   * refused with the reason.
   */
  private async checkSecurityCaseAiHoldPriority(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const picked: unknown = (updateBy.data as Record<string, unknown>)[
      "securityCaseAiHoldBelowPriorityId"
    ];

    if (picked === undefined || picked === null) {
      return;
    }

    const pickedId: string = picked.toString();

    if (!ObjectID.isValidUUID(pickedId)) {
      throw new BadDataException(
        "Pick one of this project's case priorities for OneUptime AI to respond first below.",
      );
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      { _id: true } as Select<Model>,
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      const priorities: Array<SecurityCasePriority> = (
        await loadSecurityCaseValues().getForProject(project.id)
      ).priorities;
      const priority: SecurityCasePriority | null = SecurityCasePriorities.find(
        priorities,
        pickedId,
      );

      if (!priority) {
        throw new BadDataException(
          "Pick one of this project's case priorities for OneUptime AI to respond first below.",
        );
      }

      if (priority.isArchived) {
        throw new BadDataException(
          `${priority.name || "This priority"} is archived. Pick a priority your cases still use for OneUptime AI to respond first below.`,
        );
      }
    }
  }

  /*
   * The proxies Security Events trusts to forward a client's address
   * (Security Events > Connections, under More settings; #10416): one IP
   * address or range a line. Refused with the reason when an entry is
   * neither or there are too many, never stored and read as no proxy later.
   * Kept one way - each address or range as NetworkAddressBlock writes it,
   * once, a line each - and a blank list as none.
   */
  public applySecurityTrustedProxyRules(data: {
    securityTrustedProxies?: unknown;
  }): void {
    if (data.securityTrustedProxies === undefined) {
      return;
    }

    if (data.securityTrustedProxies === null) {
      return;
    }

    if (typeof data.securityTrustedProxies !== "string") {
      throw new BadDataException(
        "Trusted Proxies must be text: one IP address or range a line.",
      );
    }

    const error: string | null = getTrustedProxyListError(
      data.securityTrustedProxies,
    );

    if (error) {
      throw new BadDataException(error);
    }

    const blocks: Array<string> = readTrustedProxyList(
      data.securityTrustedProxies,
    ).blocks.map((block: { text: string }): string => {
      return block.text;
    });

    data.securityTrustedProxies = blocks.length > 0 ? blocks.join("\n") : null;
  }

  /*
   * The format the project's access logs are written in (#11048, Security
   * Events > Connections > Access Logs): an nginx log_format OneUptime can
   * read a line by, kept as given. Refused with the reason when it is not
   * one - no field, a quote that never closes, no address that connected,
   * an X-Forwarded-For whose end cannot be told - never stored and read
   * later as no format. A blank one is none.
   */
  public applySecurityAccessLogFormatRules(data: {
    securityAccessLogFormat?: unknown;
  }): void {
    if (
      data.securityAccessLogFormat === undefined ||
      data.securityAccessLogFormat === null
    ) {
      return;
    }

    if (typeof data.securityAccessLogFormat !== "string") {
      throw new BadDataException(
        "Your access log format must be text: an nginx log_format.",
      );
    }

    const format: string = data.securityAccessLogFormat.trim();

    if (!format) {
      data.securityAccessLogFormat = null;
      return;
    }

    if (format.length > MAX_ACCESS_LOG_FORMAT_LENGTH) {
      throw new BadDataException(
        getAccessLogFormatError(format) || "Your log format is too long.",
      );
    }

    const error: string | null = getAccessLogFormatError(format);

    if (error) {
      throw new BadDataException(error);
    }

    data.securityAccessLogFormat = format;
  }

  /*
   * The project's own call message (#12547, Utils/Call/OnCallPageCallMessage):
   * text of at most CALL_MESSAGE_TEMPLATE_MAX_LENGTH characters whose every
   * placeholder is one a call can say, stored trimmed - or none, null or
   * blank text, stored as null, which says the title. Anything else is
   * refused with what is wrong, never stored for a call to skip later. A
   * write that leaves it out is not judged on it.
   */
  public applyCallMessageTemplateRules(data: {
    callMessageTemplate?: unknown;
  }): void {
    if (data.callMessageTemplate === undefined) {
      return;
    }

    const problem: CallMessageTemplateProblem | null =
      getCallMessageTemplateProblem(data.callMessageTemplate);

    if (problem) {
      throw new BadDataException(describeCallMessageTemplateProblem(problem));
    }

    data.callMessageTemplate = toStoredCallMessageTemplate(
      data.callMessageTemplate,
    );
  }

  public applyAiContextRules(data: { aiContext?: unknown }): void {
    if (data.aiContext === undefined) {
      return;
    }

    const problem: string | null = getAiContextProblem({
      value: data.aiContext,
      owner: AiContextOwner.Project,
    });

    if (problem) {
      throw new BadDataException(problem);
    }

    if (typeof data.aiContext === "string" && !data.aiContext.trim()) {
      data.aiContext = null;
    }
  }

  /*
   * The layout the project's network topology maps open on (issue #5378):
   * one of the layouts' ids (Types/NetworkDevice/NetworkTopologyLayout),
   * stored trimmed, or nothing - null or blank text, stored as null - which
   * hands each map back its own default. Anything else is refused with the
   * ids it may be, never stored for the map to ignore later. A write that
   * leaves it out is not judged on it.
   */
  public applyDefaultNetworkTopologyLayoutRules(data: {
    defaultNetworkTopologyLayout?: unknown;
  }): void {
    if (data.defaultNetworkTopologyLayout === undefined) {
      return;
    }

    const problem: string | null = NetworkTopologyLayoutUtil.getProblem(
      data.defaultNetworkTopologyLayout,
    );

    if (problem) {
      throw new BadDataException(problem);
    }

    data.defaultNetworkTopologyLayout = NetworkTopologyLayoutUtil.parse(
      data.defaultNetworkTopologyLayout,
    );
  }

  /*
   * How long a device the project's network saw stays on the Discovered
   * Devices list once nothing sees it (issue #6389): one of the choices in
   * Types/NetworkDevice/DiscoveredDeviceRetention, or 0 to keep every
   * device, stored as a number. Anything else is refused with the choices -
   * null too, since the column always holds a value. A write that leaves it
   * out is not judged on it.
   */
  public applyDiscoveredDeviceRetentionRules(data: {
    discoveredDeviceRetentionInDays?: unknown;
  }): void {
    if (data.discoveredDeviceRetentionInDays === undefined) {
      return;
    }

    const problem: string | null = getDiscoveredDeviceRetentionProblem(
      data.discoveredDeviceRetentionInDays,
    );

    if (problem) {
      throw new BadDataException(problem);
    }

    data.discoveredDeviceRetentionInDays = toDiscoveredDeviceRetentionInDays(
      data.discoveredDeviceRetentionInDays,
    );
  }

  /*
   * How long a resolved incident and a resolved alert stay (issue #6903):
   * each one of the choices in Types/Retention/ResolvedRecordRetention, or 0
   * to keep every one, stored as a number. Anything else is refused with the
   * choices - null too, since the columns always hold a value, and a number
   * that is not a choice, which must never delete more than was meant. A
   * write that leaves a column out is not judged on it.
   *
   * The server's maximum (issue #6941) does not refuse a longer length or
   * Never: it holds them where incidents are deleted, so an API client that
   * writes what it always wrote keeps working, and a project gets back what
   * it picked once the maximum is lifted.
   *
   * The postmortem statuses that keep an incident (issue #6945) are a list
   * of ids, never empty - stored lower case, each once - or null for the
   * Completed status; assertKeptPostmortemStatusesAreTheProjects checks they
   * are the project's own.
   */
  public applyResolvedRecordRetentionRules(data: {
    incidentRetentionInDays?: unknown;
    alertRetentionInDays?: unknown;
    keepIncidentsInPostmortemStatusIds?: unknown;
  }): void {
    if (data.keepIncidentsInPostmortemStatusIds !== undefined) {
      const problem: string | null = getKeptPostmortemStatusIdsProblem(
        data.keepIncidentsInPostmortemStatusIds,
      );

      if (problem) {
        throw new BadDataException(problem);
      }

      data.keepIncidentsInPostmortemStatusIds =
        readKeptPostmortemStatusIds(data.keepIncidentsInPostmortemStatusIds) ||
        null;
    }

    const columns: Array<{
      column: "incidentRetentionInDays" | "alertRetentionInDays";
      kind: ResolvedRecordKind;
    }> = [
      { column: "incidentRetentionInDays", kind: ResolvedRecordKind.Incident },
      { column: "alertRetentionInDays", kind: ResolvedRecordKind.Alert },
    ];

    for (const { column, kind } of columns) {
      if (data[column] === undefined) {
        continue;
      }

      const problem: string | null = getResolvedRecordRetentionProblem(
        data[column],
        kind,
      );

      if (problem) {
        throw new BadDataException(problem);
      }

      data[column] = toResolvedRecordRetentionInDays(data[column]);
    }
  }

  /*
   * The columns the project's lists show everyone who has not chosen their
   * own (Project.defaultTableColumns): lists' keys to layouts of column ids,
   * within DefaultTableColumnsUtil's limits, stored tidied (each id once, no
   * empty layout) - or nothing, null or an object with no layout, stored as
   * null, which hands every list back its own columns. Anything else is
   * refused with what is wrong, never stored for the lists to ignore later.
   * A write that leaves it out is not judged on it.
   */
  public applyDefaultTableColumnsRules(data: {
    defaultTableColumns?: unknown;
  }): void {
    if (data.defaultTableColumns === undefined) {
      return;
    }

    const problem: string | null = DefaultTableColumnsUtil.getProblem(
      data.defaultTableColumns,
    );

    if (problem) {
      throw new BadDataException(problem);
    }

    data.defaultTableColumns = DefaultTableColumnsUtil.toJSON(
      DefaultTableColumnsUtil.parse(data.defaultTableColumns),
    );
  }

  /*
   * The project's default ladder (Project.defaultPagingLadder, #7449): steps
   * of a channel a default may name and a wait, within
   * getPagingLadderDefaultProblem's limits, stored tidied (in paging order,
   * a channel at one wait once) - or nothing, null or no steps, stored as
   * null, which turns the default off. Anything else is refused with what is
   * wrong, never stored for a verification to page somebody wrongly by later.
   * A write that leaves it out is not judged on it.
   */
  public applyDefaultPagingLadderRules(data: {
    defaultPagingLadder?: unknown;
  }): void {
    if (data.defaultPagingLadder === undefined) {
      return;
    }

    const problem: string | null = getPagingLadderDefaultProblem(
      data.defaultPagingLadder,
    );

    if (problem) {
      throw new BadDataException(problem);
    }

    data.defaultPagingLadder = toPagingLadderDefaultJSON(
      readPagingLadderDefault(data.defaultPagingLadder),
    );
  }

  /*
   * The audit log retention a project sets (Project Settings > Audit Logs >
   * Settings, or the API): a whole number of days from 7 to 180
   * (Types/AuditLog/AuditLogRetention), the range the settings form checks,
   * stored as a number. Anything else - a negative, 0, a fraction, 500, no
   * value, text - is refused with that range, never stored for the recorder
   * and a failing export to read as something else later. Who may write it
   * is still the column's access control and, on OneUptime Cloud, its plan.
   * A write that leaves it out is not judged on it, so a project that holds
   * a value from before the server checked keeps saving everything else; it
   * reads as the nearest retention in the range.
   */
  public applyAuditLogRetentionRules(data: {
    auditLogsRetentionInDays?: unknown;
  }): void {
    if (data.auditLogsRetentionInDays === undefined) {
      return;
    }

    const error: string | null = getAuditLogRetentionError(
      data.auditLogsRetentionInDays,
    );

    if (error) {
      throw new BadDataException(error);
    }

    data.auditLogsRetentionInDays = coerceNumericColumnValue(
      data.auditLogsRetentionInDays,
    );
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    data: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(data);

    if (!data.data.name) {
      throw new BadDataException("Give the project a name.");
    }

    this.applyDataResidencyRules(data.data);
    this.applyNumberPrefixRules(data.data);
    this.applyNextNumberRules(data.data);
    this.applyAiDailyLimitRules(data.data);
    this.applyAiRunLimitRules(data.data);
    TelemetryIngestionBudgetValidation.applyBudgetColumnRules(
      data.data as unknown as Record<string, unknown>,
      { allowZero: true },
    );
    TelemetryIngestionBudgetValidation.applyProjectSignalShareColumnRules(
      data.data as unknown as Record<string, unknown>,
    );
    TelemetryRetentionLimits.applyProjectMaxOverrideRule(
      data.data as unknown as Record<string, unknown>,
    );
    if (!data.props.isRoot) {
      await TelemetryRetentionLimits.assertProjectTelemetryRetentionWithinLimit(
        {
          patch: data.data as unknown as Record<string, unknown>,
        },
      );
    }
    this.applyAiContextRules(data.data as { aiContext?: unknown });
    this.applyCallMessageTemplateRules(
      data.data as { callMessageTemplate?: unknown },
    );
    this.applySecurityRiskRules(
      data.data as { securityRiskCaseThreshold?: unknown },
    );
    this.applySecurityAutomaticResponseLimitRules(
      data.data as { securityAutomaticResponseMaxBlocksPerHour?: unknown },
    );
    this.applySecurityCaseAiHoldRules(
      data.data as {
        securityCaseAiHoldMinutes?: unknown;
        securityCaseAiHoldBelowPriorityId?: unknown;
      },
      { isCreate: true },
    );
    this.applySecurityTrustedProxyRules(
      data.data as { securityTrustedProxies?: unknown },
    );
    this.applySecurityAccessLogFormatRules(
      data.data as { securityAccessLogFormat?: unknown },
    );
    this.applyDefaultNetworkTopologyLayoutRules(
      data.data as { defaultNetworkTopologyLayout?: unknown },
    );
    this.applyDiscoveredDeviceRetentionRules(
      data.data as { discoveredDeviceRetentionInDays?: unknown },
    );
    this.applyResolvedRecordRetentionRules(
      data.data as {
        incidentRetentionInDays?: unknown;
        alertRetentionInDays?: unknown;
        keepIncidentsInPostmortemStatusIds?: unknown;
      },
    );
    this.applyDefaultTableColumnsRules(
      data.data as { defaultTableColumns?: unknown },
    );
    this.applyDefaultPagingLadderRules(
      data.data as { defaultPagingLadder?: unknown },
    );
    this.applyAuditLogRetentionRules(
      data.data as { auditLogsRetentionInDays?: unknown },
    );

    /*
     * The Welcome checklist starts here, whatever the caller sent: a new
     * project never had the checklist before it, so it is never looked at
     * as one that did (Types/WelcomeChecklist/WelcomeChecklistState), and
     * nobody has chosen its goals yet.
     */
    data.data.welcomeChecklistState = toWelcomeChecklistStateJSON(
      getNewProjectWelcomeChecklistState(),
    );
    delete data.data.goals;

    if (data.props.userId) {
      RelationIdUtil.stamp(
        data.data as unknown as Record<string, unknown>,
        CREATED_BY_USER_KEYS,
        data.props.userId,
      );
    } else {
      throw new NotAuthorizedException(
        "You must be signed in to create a project.",
      );
    }

    // A new project starts from the defaults, so any audit setting above them widens.
    await this.assertAuditLogSettingsChangeIsLicensed({
      requested: data.data as unknown as Record<string, unknown>,
      props: data.props,
      loadCurrentSettings: async (): Promise<
        Array<StoredProjectAuditLogSettings>
      > => {
        return [DEFAULT_PROJECT_AUDIT_LOG_SETTINGS];
      },
    });

    // Where the project was bought, from a reseller's promo code. See below.
    let resellerFromPromoCode: ProjectResellerFromPromoCode | undefined =
      undefined;

    logger.debug("Creating project for user " + data.props.userId, {
      userId: data.props.userId?.toString(),
    } as LogAttributes);

    const user: User | null = await UserService.findOneById({
      id: data.props.userId,
      select: {
        name: true,
        email: true,
        isMasterAdmin: true,
        companyPhoneNumber: true,
        companyName: true,
        utmCampaign: true,
        utmSource: true,
        utmMedium: true,
        utmTerm: true,
        utmContent: true,
        utmId: true,
        utmSourcePlatform: true,
        utmCreativeFormat: true,
        utmMarketingTactic: true,
        gadSource: true,
        gadCampaignId: true,
        utmUrl: true,
        clickIds: true,
        firstTouchAttribution: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!user) {
      throw new BadDataException("User not found.");
    }

    // Check if project creation is restricted to admins only
    const shouldDisableProjectCreation: boolean =
      await DatabaseConfig.shouldDisableUserProjectCreation();
    if (shouldDisableProjectCreation && !user.isMasterAdmin) {
      throw new NotAuthorizedException(
        "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.",
      );
    }

    if (IsBillingEnabled) {
      if (!data.data.paymentProviderPlanId) {
        throw new BadDataException("Plan required to create the project.");
      }

      data.data.planName = this.getPlanType(data.data.paymentProviderPlanId);

      /*
       * The project's own settings that a plan sells (its audit logs,
       * Require SSO) are checked against the plan it is created on, after
       * this hook, by the create's column check (ColumnPermission) - as
       * every record's settings are checked against its project's plan.
       * Not against the plan of the project the request was sent from,
       * nor against none when it was sent from no project. A new project
       * has no subscription yet, so none that is unpaid. A copy: the
       * request's own props are left as they are.
       */
      data.props = {
        ...data.props,
        currentPlan: data.data.planName,
        isSubscriptionUnpaid: false,
      };

      if (data.data.paymentProviderPromoCode) {
        /*
         * check if it exists in promcode table. Not all promocodes are in the table, only reseller ones are.
         * If they are not in the table, allow projetc creation to proceed.
         * If they are in the project table, then see if anyn restrictions on reseller plan apply and if it does,
         * apply those restictions to the project.
         */

        const promoCode: PromoCode | null = await PromoCodeService.findOneBy({
          query: {
            promoCodeId: data.data.paymentProviderPromoCode,
          },
          select: {
            isPromoCodeUsed: true,
            userEmail: true,
            resellerPlan: {
              _id: true,
              planType: true,
              monitorLimit: true,
              teamMemberLimit: true,
            } as Select<ResellerPlan>,
            resellerId: true,
            resellerLicenseId: true,
            planType: true,
            resellerPlanId: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (promoCode) {
          // check if the same user is creating the project.
          if (promoCode.userEmail?.toString() !== user.email?.toString()) {
            throw new BadDataException(
              "This promo code belongs to another account. Leave Promo Code empty to create the project without it.",
            );
          }

          if (promoCode.isPromoCodeUsed) {
            throw new BadDataException(
              "This promo code has already been used. Leave Promo Code empty to create the project without it.",
            );
          }

          if (promoCode.resellerPlan?.monitorLimit) {
            data.data.activeMonitorsLimit =
              promoCode.resellerPlan?.monitorLimit;
          }

          if (promoCode.resellerPlan?.teamMemberLimit) {
            data.data.seatLimit = promoCode.resellerPlan?.teamMemberLimit;
          }

          if (promoCode.planType !== data.data.planName) {
            throw new BadDataException(
              "Promocode is not valid for this plan. Please select the " +
                promoCode.planType +
                " plan.",
            );
          }

          /*
           * Where the project was bought - the promo code's reseller, its
           * plan and the license - is OneUptime's to write, and no caller's:
           * the columns take no caller's create, so it is written once the
           * creator has passed every check of the create
           * (onCreatePermitted), not here, where the create's column check
           * would hold it against the creator.
           */
          resellerFromPromoCode = {
            resellerId: promoCode.resellerId || undefined,
            resellerPlanId: promoCode.resellerPlanId || undefined,
            resellerLicenseId: promoCode.resellerLicenseId || undefined,
          };
        }
      }

      if (
        data.data.paymentProviderPromoCode &&
        !(await BillingService.isPromoCodeValid(
          data.data.paymentProviderPromoCode,
        ))
      ) {
        throw new BadDataException(
          "This promo code is not valid. Check it for typos, or leave Promo Code empty to create the project without it.",
        );
      }

      // check if promocode is valid.
    }

    // check if the user has the project with the same name. If yes, reject.

    let existingProjectWithSameNameCount: number = 0;

    // The caller's own projects with the name, as the check reads them.
    const ownProjectWithSameName: Query<Model> = {
      _id: QueryHelper.any(
        data.props.userGlobalAccessPermission?.projectIds.map(
          (item: ObjectID) => {
            return item.toString();
          },
        ) || [],
      ),
      name: QueryHelper.findWithSameText(data.data.name!),
    };

    if (
      data.props.userGlobalAccessPermission &&
      data.props.userGlobalAccessPermission?.projectIds.length > 0
    ) {
      existingProjectWithSameNameCount = (
        await this.countBy({
          query: ownProjectWithSameName,
          props: {
            isRoot: true,
          },
        })
      ).toNumber();
    }

    /*
     * With the code a program tells a taken name by (#10065), and the
     * project that has it, by its id (NameTakenBy, #11397). It is one of the
     * person's own: the check's query holds it to the projects their access
     * says they belong to, and every member reads their project (Project
     * User, which membership itself grants, is one of its reads). A new
     * project is asked for outside any project, so the props of the request
     * hold no permission in that one: it is read as OneUptime, by that
     * query alone.
     */
    if (existingProjectWithSameNameCount > 0) {
      throw new NameTakenException(
        "You already have a project with the same name. Choose another name.",
        await NameTakenBy.find({
          service: this,
          query: ownProjectWithSameName,
          props: {
            isRoot: true,
          },
        }),
      );
    }

    data.data.createdOwnerName = user.name!;
    data.data.createdOwnerEmail = user.email!;
    data.data.createdOwnerPhone = user.companyPhoneNumber!;
    data.data.createdOwnerCompanyName = user.companyName!;

    /*
     * UTM info, copied field by field off the shared contract rather than
     * hand-listed. Hand-listing is how Project ended up with four columns
     * (utmId and its GA4 siblings) that the schema had but nothing ever wrote.
     */
    const projectRow: JSONObject = data.data as unknown as JSONObject;
    const userRow: JSONObject = user as unknown as JSONObject;

    for (const propertyKey of [...UtmPropertyKeys, UtmUrlPropertyKey]) {
      projectRow[propertyKey] = userRow[propertyKey];
    }

    // Ad attribution info (click IDs + first touch).
    data.data.clickIds = user.clickIds!;
    data.data.firstTouchAttribution = user.firstTouchAttribution!;

    /*
     * A new project starts with a prefix for each kind of number (INC-, IE-,
     * ALT-, AE-, SM-, CASE-) unless the create request set one itself.
     */
    const newProject: Record<string, unknown> = data.data as unknown as Record<
      string,
      unknown
    >;

    for (const info of NUMBER_PREFIX_COLUMNS) {
      if (!newProject[info.column]) {
        newProject[info.column] = info.defaultForNewProjects;
      }
    }

    this.applyNewProjectAiDefaults(data.data);
    this.applyNewProjectSecurityDefaults(data.data);
    this.applyNewProjectNameDefaults(data.data);

    const carryForward: ProjectCreateCarryForward = {
      isCreatorMasterAdmin: user.isMasterAdmin === true,
      resellerFromPromoCode: resellerFromPromoCode,
    };

    return Promise.resolve({ createBy: data, carryForward: carryForward });
  }

  /*
   * The last step before a project is written, once its creator has passed
   * every permission and plan check:
   *
   *   - a project created from a reseller's promo code records where it was
   *     bought - the reseller, its plan and the license, as the promo code
   *     holds them (onBeforeCreate read it). No caller may write them: they
   *     are written here, after the create's column check, under their ID
   *     columns alone;
   *   - a project that would require SSO - itself, or because the whole
   *     server does - needs a provider that signs people in to it, as an
   *     update to Require SSO to Sign In does
   *     (Utils/SsoRequirementChanges.beforeProjectCreate). Checked under the
   *     lock on the server's sign-in rules, held until the project is
   *     written (onCreateSuccess) or its create fails (onCreateError) - kept
   *     by the create's one OnCreate, the very object those hooks are handed
   *     too, so it is given back however the create ends.
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    const carryForward: ProjectCreateCarryForward | null =
      (onCreate.carryForward as ProjectCreateCarryForward | null) || null;

    this.writeResellerFromPromoCode(
      onCreate.createBy.data,
      carryForward?.resellerFromPromoCode,
    );

    await SsoRequirementChanges.beforeProjectCreate({
      create: onCreate,
      isCreatorExemptFromServerRule:
        carryForward?.isCreatorMasterAdmin === true,
    });
  }

  /*
   * Writes where a project was bought onto the project being created, from
   * the reseller's promo code it is created with (onBeforeCreate), under the
   * columns' ID names alone: a relation beside one would be stored in its
   * place. Nothing for a project created without one.
   */
  public writeResellerFromPromoCode(
    project: Model,
    reseller: ProjectResellerFromPromoCode | undefined,
  ): void {
    if (!reseller) {
      return;
    }

    const row: Record<string, unknown> = project as unknown as Record<
      string,
      unknown
    >;

    if (reseller.resellerId) {
      RelationIdUtil.stamp(
        row,
        ["resellerId", "reseller"],
        reseller.resellerId,
      );
    }

    if (reseller.resellerPlanId) {
      RelationIdUtil.stamp(
        row,
        ["resellerPlanId", "resellerPlan"],
        reseller.resellerPlanId,
      );
    }

    if (reseller.resellerLicenseId) {
      project.resellerLicenseId = reseller.resellerLicenseId;
    }
  }

  /*
   * A create that fails once its sign-in check holds the lock - in a step
   * just before the INSERT, at the INSERT, or in onCreateSuccess before it
   * gave the lock back - reaches no other hook: the lock is given back here,
   * whatever happened - or, when the database may still commit the project
   * (its COMMIT went unanswered), kept until it would have cancelled it
   * (SsoRequirementChanges). DatabaseService.create hands every failure
   * after onBeforeCreate to this hook, with the create's one OnCreate - the
   * very object onCreatePermitted kept the lock by.
   */
  @CaptureSpan()
  protected override async onCreateError(
    error: Exception,
    onCreate?: OnCreate<Model> | undefined,
    failedStatement?: StatementContext | undefined,
  ): Promise<Exception> {
    await SsoRequirementChanges.afterFailedProjectCreate(
      onCreate,
      error,
      failedStatement,
    );

    return error;
  }

  /*
   * A new project starts with every AI feature on: each per-feature switch
   * in NEW_PROJECT_AI_DEFAULT_COLUMNS is turned on unless the create request
   * set it itself (a request that says false keeps false). The columns'
   * database default stays false, so projects that existed before this are
   * never switched on by an upgrade, and a create that bypasses this hook
   * entirely gets the old behaviour rather than a surprise.
   *
   * On means allowed, not running: each feature still needs what it always
   * needed (an LLM provider, AI balance, a connected repository and a
   * capable Runner for the ones that open pull requests), and Enable AI
   * turns all of them off at once.
   */
  public applyNewProjectAiDefaults(data: NewProjectAiDefaults): void {
    for (const column of NEW_PROJECT_AI_DEFAULT_COLUMNS) {
      if (data[column] === undefined || data[column] === null) {
        data[column] = true;
      }
    }
  }

  /*
   * A new project opens security cases from entity risk: when what its
   * rules, threat intel and connected products found about one user, host or
   * address adds up to its threshold (Types/SecurityCase/SecurityEntityRisk).
   * On unless the create request set it itself. The column's database
   * default stays false, so a project that existed before opens no case
   * from risk until someone turns it on.
   *
   * And it trusts no private address as a proxy unlisted (#11389,
   * Project.securityTrustPrivateAddresses): a TCP proxy at one would pass on
   * the X-Forwarded-For a client wrote. Off unless the create request set it
   * itself. That column's database default stays on, so a project that
   * existed before keeps trusting its HTTP proxies inside its network as it
   * did, until someone turns it off.
   */
  public applyNewProjectSecurityDefaults(data: {
    enableSecurityRiskCases?: boolean | null | undefined;
    securityTrustPrivateAddresses?: boolean | null | undefined;
  }): void {
    if (
      data.enableSecurityRiskCases === undefined ||
      data.enableSecurityRiskCases === null
    ) {
      data.enableSecurityRiskCases = true;
    }

    if (
      data.securityTrustPrivateAddresses === undefined ||
      data.securityTrustPrivateAddresses === null
    ) {
      data.securityTrustPrivateAddresses = false;
    }
  }

  /*
   * A new project requires unique names (#10761): two monitors, templates or
   * other records of one kind never share a name in it, so a name picks one
   * record wherever it is shown, searched or looked up - a Terraform data
   * source by name included. On unless the create request set it itself (a
   * request that says false keeps false). The column's database default
   * stays false, so a project that existed before keeps letting names repeat
   * until an owner turns it on under Project Settings > Project: its API
   * clients and Terraform configurations may rely on them.
   */
  public applyNewProjectNameDefaults(data: {
    requireUniqueNames?: boolean | null | undefined;
  }): void {
    if (
      data.requireUniqueNames === undefined ||
      data.requireUniqueNames === null
    ) {
      data.requireUniqueNames = true;
    }
  }

  /*
   * An update that failed - refused or thrown, an auto recharge charge
   * included - once a stricter sign-in rule held its locks: they are given
   * back - or, when the database may still apply the write, kept until it
   * would have cancelled it (SsoRequirementChanges).
   */
  @CaptureSpan()
  protected override async onUpdateError(
    error: Exception,
    onUpdate?: OnUpdate<Model> | undefined,
    failedStatement?: StatementContext | undefined,
  ): Promise<Exception> {
    if (onUpdate) {
      await SsoRequirementChanges.afterFailedUpdate(
        onUpdate.updateBy,
        error,
        failedStatement,
      );
    }

    return error;
  }

  /*
   * Session replay is gated on the project's org-wide allow flag, and the
   * ingest gate caches the resolved policy per pod. Turning the flag off has
   * to reach every pod now, not after the cache TTL plus the config
   * endpoint's browser cache - roughly six minutes - so the Redis kill key
   * is written here. Best effort: a Redis outage only means the ordinary
   * cache expiry applies.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    // The locks a stricter sign-in rule held for its check (onUpdatePermitted).
    await SsoRequirementChanges.afterUpdate(onUpdate.updateBy);

    const updateData: Record<string, unknown> = onUpdate.updateBy
      .data as unknown as Record<string, unknown>;

    this.invalidateAuditLogSettingsCache(updateData, updatedItemIds);

    /*
     * A project's ingestion budget or signal share changed: this server's
     * ingest reads it again at once, every other server within
     * TelemetryIngestionBudgetSettings' minute.
     */
    if (isTelemetryIngestionBudgetProjectColumnTouched(updateData)) {
      for (const projectId of updatedItemIds) {
        TelemetryIngestionBudgetSettings.clearProjectCache(projectId);
        // Its team and label budgets are held to it (#6386).
        TelemetryIngestAttributionSettings.forgetProject(projectId);
      }
    }

    /*
     * A project's telemetry retention or maximum override changed: drop this
     * server's and Redis's cached project retention context immediately so new
     * telemetry picks up the new retention right away (issue #11838).
     */
    if (isProjectTelemetryRetentionColumnTouched(updateData)) {
      for (const projectId of updatedItemIds) {
        await OTelIngestService.invalidateProjectRetentionCache(projectId);
      }
    }

    /*
     * Its usage started or stopped being published as metrics (#6355): this
     * server's telemetry worker reads it again at once, every other server's
     * within TelemetryIngestAttributionSettings' minute.
     */
    if (updateData["publishTelemetryUsageMetrics"] !== undefined) {
      for (const projectId of updatedItemIds) {
        TelemetryIngestAttributionSettings.forgetProject(projectId);
      }
    }

    /*
     * The active monitor limit is read and cached with the plan
     * (getCurrentPlan): a new one - a reseller's change of tier, or a master
     * admin's edit - holds this server's monitor creates at once, and every
     * other server's within the cache's minute.
     */
    if (updateData["activeMonitorsLimit"] !== undefined) {
      for (const projectId of updatedItemIds) {
        this.forgetCurrentPlan(projectId);
      }
    }

    /*
     * Require Incoming Request Secret turned on or off: the next request to
     * the project's Incoming Request monitors is judged by it, on every
     * server (IncomingRequestSecretPolicy keeps it in Redis).
     */
    if (updateData["requireIncomingRequestSecret"] !== undefined) {
      for (const projectId of updatedItemIds) {
        await IncomingRequestSecretPolicy.forget(projectId);
      }
    }

    /*
     * Blocked or unblocked: this server reads the flag again on the next
     * request, and every other server is told to (RealtimeAccessChanges) -
     * so the project's API requests are refused or let in again, its
     * members' live updates stop, and its status pages and public
     * dashboards go down or come back, everywhere at once. A server the
     * channel does not reach (a worker, Valkey down) catches up within
     * BLOCKED_PROJECT_CACHE_TTL_MS. Hook-only: a write made with
     * `ignoreHooks: true` waits out the TTL everywhere.
     */
    if (updateData["isBlocked"] !== undefined) {
      for (const projectId of updatedItemIds) {
        this.forgetBlockedStatus(projectId);

        RealtimeAccessChanges.announce({
          kind: RealtimeAccessChangeKind.ProjectBlockChanged,
          projectId: projectId.toString(),
        });
      }
    }

    /*
     * Served again - unblocked, or its subscriptions active again: the probe
     * work its probes' claims set aside while it was not served is due now,
     * and each probe that work is on is told (ProjectsServedAgain, #12697),
     * rather than the project waiting up to twenty minutes for its first
     * check.
     */
    await ProjectsServedAgain.resume({
      projectIds: updatedItemIds,
      servedBefore:
        (onUpdate.carryForward as ProjectUpdateCarryForward | null)
          ?.projectsServedBefore || null,
    });

    await this.syncInvoiceDetailsToPaymentProvider(updateData, updatedItemIds);

    /*
     * OneUptime AI or fixing turned off: the pages AI holds while it works
     * go to people at once, saying why (AiFirstResponder). Turned on, they
     * change nothing - holds start with new records.
     */
    const isAiTurnedOff: boolean = updateData["enableAi"] === false;
    const isIncidentFixingTurnedOff: boolean =
      updateData["enableAutomaticIncidentRemediation"] === false;
    const isAlertFixingTurnedOff: boolean =
      updateData["enableAutomaticAlertRemediation"] === false;

    if (isAiTurnedOff || isIncidentFixingTurnedOff || isAlertFixingTurnedOff) {
      for (const projectId of updatedItemIds) {
        await AiFirstResponder.onProjectAiSettingsChanged({
          projectId: projectId,
          isAiTurnedOff: isAiTurnedOff,
          isIncidentFixingTurnedOff: isIncidentFixingTurnedOff,
          isAlertFixingTurnedOff: isAlertFixingTurnedOff,
        });
      }
    }

    /*
     * Letting OneUptime AI respond first to security cases, working them end
     * to end, or AI itself turned off (#10353): every case OneUptime AI
     * holds goes to people at once, saying why (SecurityCaseAiHold).
     * Turned on, nothing changes - holds start with new cases.
     */
    if (
      isAiTurnedOff ||
      updateData["enableAutomaticSecurityCaseResponse"] === false ||
      updateData["enableSecurityCaseAiRespondsFirst"] === false
    ) {
      for (const projectId of updatedItemIds) {
        await loadSecurityCaseAiHold().onProjectSettingsChanged({
          projectId: projectId,
        });
      }
    }

    this.announceSignInRulesChanged(
      SsoRequirementChanges.takeProjectsWhoseRuleChanged(
        onUpdate.updateBy,
        updatedItemIds,
      ),
    );

    if (!("isSessionReplayAllowed" in updateData)) {
      return onUpdate;
    }

    const isTurningOff: boolean = updateData["isSessionReplayAllowed"] !== true;

    for (const projectId of updatedItemIds) {
      try {
        SessionReplayGateCacheStore.clearCache(projectId);

        if (isTurningOff) {
          await SessionReplayGateCacheStore.markProjectDisabled(projectId);
        } else {
          /*
           * Re-enabling has to drop a kill key left over from an earlier
           * disable, or the project stays refused for the rest of its TTL.
           */
          await SessionReplayGateCacheStore.clearProjectDisabled(projectId);
        }
      } catch (err) {
        logger.warn(
          `ProjectService: could not invalidate the session replay gate cache for project ${projectId.toString()}`,
        );
        logger.warn(err);
      }
    }

    return onUpdate;
  }

  /*
   * AuditLogService caches each project's audit settings for a minute, and
   * nothing invalidated that cache - so for up to a minute after someone
   * turned audit logging on, the process that saved it kept recording nothing
   * (and kept recording after it was turned off). Drop the entry as soon as a
   * column that decides what gets recorded changes: the three audit settings,
   * and the plan, which decides eligibility when billing is on. Only this
   * process's cache is reachable from here; other processes still wait out the
   * TTL. Compared against undefined rather than with `in`, because a Project
   * model instance carries every column as an own property.
   */
  private invalidateAuditLogSettingsCache(
    updateData: Record<string, unknown>,
    updatedItemIds: Array<ObjectID>,
  ): void {
    const auditLogSettingColumns: Array<string> = [
      "enableAuditLogs",
      "storeSystemEventsInAuditLogs",
      "auditLogsRetentionInDays",
      "planName",
    ];

    const hasAuditLogSettingChanged: boolean = auditLogSettingColumns.some(
      (column: string): boolean => {
        return updateData[column] !== undefined;
      },
    );

    if (!hasAuditLogSettingChanged) {
      return;
    }

    try {
      /*
       * Lazy require: AuditLogService imports ProjectService, so a top-level
       * import here would be circular.
       */
      const auditLogService: typeof AuditLogServiceType =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("./AuditLogService").default;

      for (const projectId of updatedItemIds) {
        auditLogService.invalidateProjectSettings(projectId);
      }
    } catch (err) {
      logger.warn(
        "ProjectService: could not invalidate the audit log settings cache",
      );
      logger.warn(err);
    }
  }

  /*
   * Drops this server's cached sign-in rules (Require SSO, the provider a
   * project pins, and whether each of its own SSO providers still vouches
   * for the sign-ins it gave) of the project, or of every project when none
   * is named, so the next request reads them again. Called when they
   * change, here or on another server (RealtimeAccessChanges): a provider
   * turned off or deleted is announced this way too
   * (Utils/ProjectSsoProviderChanges).
   */
  public forgetSignInRules(projectId?: ObjectID): void {
    if (!projectId) {
      this.signInRuleCache.clear();
      this.signInRuleLookups.clear();
      ProjectSsoProviderStanding.forget();
      return;
    }

    const key: string = projectId.toString().toLowerCase();

    this.signInRuleCache.delete(key);
    this.signInRuleLookups.delete(key);
    ProjectSsoProviderStanding.forget(projectId);
  }

  /*
   * The projects whose sign-in rules a write told of: every project a write
   * that asks for more wrote - Require SSO turned on, or a provider pinned,
   * whatever the rule was before - and those whose rule a write that asks
   * for less changed - Require SSO turned off, or the pinned provider
   * cleared; written back as it was, it is not one
   * (SsoRequirementChanges.takeProjectsWhoseRuleChanged). Every server reads
   * them again at once, rather than when its cached copy runs out a minute
   * later (RealtimeAccessChanges). Rules that ask for more stop a page that
   * no longer meets them hearing at once, as its API requests are refused
   * at once - the live updates already open in the project are asked again
   * as their joins were. Rules that ask for less let people back in at once
   * on every server: one that still held the old rule would refuse them
   * until it ran out.
   */
  private announceSignInRulesChanged(changedProjectIds: Array<ObjectID>): void {
    for (const projectId of changedProjectIds) {
      RealtimeAccessChanges.announce({
        kind: RealtimeAccessChangeKind.SignInRulesChanged,
        projectId: projectId.toString(),
      });
    }
  }

  /*
   * The voice the project's calls speak with through the server's Twilio
   * account (#11065, Types/Call/ProjectCallVoice): one of OneUptime's, or
   * none - the server's voice - stored as the list writes it, or null. A
   * voice the list does not hold is refused, as on a Twilio config
   * (#10948); so is a voice while the server does not let projects choose
   * one - never on OneUptime Cloud - so a write through the API says it
   * would change nothing, rather than "saved". OneUptime's own writes
   * (isRoot) are not asked.
   */
  @CaptureSpan()
  public async applyCallVoiceRules(
    data: { callVoice?: unknown },
    props: DatabaseCommonInteractionProps | undefined,
  ): Promise<void> {
    /*
     * Only a write that carries the voice itself is rewritten, so its
     * caller is held to the column's update list for what they sent: the
     * test is on the payload's own column, as the hook scan reads it
     * (Tests/Helpers/HookColumnWriteScan).
     */
    if (data.callVoice === undefined) {
      return;
    }

    const value: unknown = data.callVoice;
    const error: string | null = getCallVoiceError(value);

    if (error) {
      throw new BadDataException(error);
    }

    if (!props?.isRoot && getCallVoice(value)) {
      /*
       * The master admin's switch, or GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_
       * CALL_VOICE once it is set (#11462): never read on OneUptime Cloud.
       */
      const canChoose: boolean = IsBillingEnabled
        ? false
        : await GlobalConfigService.canProjectsChooseCallVoice();

      const refusal: string | null = ProjectCallVoice.getWriteError({
        value: value,
        isBillingEnabled: IsBillingEnabled,
        letProjectsChooseCallVoice: canChoose,
      });

      if (refusal) {
        throw new BadDataException(refusal);
      }
    }

    data.callVoice = toStoredCallVoice(value);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * Any project field could have changed; invalidate the in-process cache
     * of the sign-in rules. Cheap to refetch on the next request.
     */
    if (
      updateBy.data.requireSsoForLogin !== undefined ||
      updateBy.data.requireSsoWithSsoProviderId !== undefined
    ) {
      this.signInRuleCache.clear();
      this.signInRuleLookups.clear();
    }

    this.applyDataResidencyRules(updateBy.data);
    this.applyNumberPrefixRules(updateBy.data);
    this.applyNextNumberRules(updateBy.data);
    this.applyAiDailyLimitRules(updateBy.data);
    this.applyAiRunLimitRules(updateBy.data);

    /*
     * The project's ingestion budgets, which only a master admin writes (the
     * columns' update list is empty): valid values, 0 meaning "no limit for
     * this project". Project Owners and Admins can also split daily budgets
     * per signal (project<Signal>DailyIngestionBudgetInGB, issue #11838), each
     * positive and no higher than the project's effective total or signal cap.
     */
    TelemetryIngestionBudgetValidation.applyBudgetColumnRules(
      updateBy.data as unknown as Record<string, unknown>,
      { allowZero: true },
    );
    TelemetryIngestionBudgetValidation.applyProjectSignalShareColumnRules(
      updateBy.data as unknown as Record<string, unknown>,
    );
    TelemetryRetentionLimits.applyProjectMaxOverrideRule(
      updateBy.data as unknown as Record<string, unknown>,
    );
    this.applyAiContextRules(updateBy.data as { aiContext?: unknown });
    this.applySecurityRiskRules(
      updateBy.data as { securityRiskCaseThreshold?: unknown },
    );
    this.applySecurityAutomaticResponseLimitRules(
      updateBy.data as { securityAutomaticResponseMaxBlocksPerHour?: unknown },
    );
    this.applySecurityCaseAiHoldRules(
      updateBy.data as {
        securityCaseAiHoldMinutes?: unknown;
        securityCaseAiHoldBelowPriorityId?: unknown;
      },
      { isCreate: false },
    );
    this.applySecurityTrustedProxyRules(
      updateBy.data as { securityTrustedProxies?: unknown },
    );
    this.applySecurityAccessLogFormatRules(
      updateBy.data as { securityAccessLogFormat?: unknown },
    );
    this.applyDefaultNetworkTopologyLayoutRules(
      updateBy.data as { defaultNetworkTopologyLayout?: unknown },
    );
    this.applyDiscoveredDeviceRetentionRules(
      updateBy.data as { discoveredDeviceRetentionInDays?: unknown },
    );
    this.applyResolvedRecordRetentionRules(
      updateBy.data as {
        incidentRetentionInDays?: unknown;
        alertRetentionInDays?: unknown;
        keepIncidentsInPostmortemStatusIds?: unknown;
      },
    );
    this.applyDefaultTableColumnsRules(
      updateBy.data as { defaultTableColumns?: unknown },
    );
    this.applyDefaultPagingLadderRules(
      updateBy.data as { defaultPagingLadder?: unknown },
    );
    this.applyAuditLogRetentionRules(
      updateBy.data as { auditLogsRetentionInDays?: unknown },
    );
    await this.applyCallVoiceRules(
      updateBy.data as { callVoice?: unknown },
      updateBy.props,
    );
    this.applyCallMessageTemplateRules(
      updateBy.data as { callMessageTemplate?: unknown },
    );

    await this.assertAuditLogSettingsChangeIsLicensed({
      requested: updateBy.data as unknown as Record<string, unknown>,
      props: updateBy.props,
      loadCurrentSettings: (): Promise<
        Array<StoredProjectAuditLogSettings>
      > => {
        return this.findAuditLogSettingsInCallerScope({
          updateBy: updateBy,
          props: updateBy.props,
        });
      },
    });

    // Public note approval turns on only with somebody to approve.
    await this.assertPublicNoteApprovalCanTurnOn(updateBy);

    // Requiring an on-call policy on declare turns on only with an active policy.
    await this.assertRequireOnCallPolicyWhenDeclaringIncidentCanTurnOn(
      updateBy,
    );

    // Requiring an incoming request secret turns on only with a secret to send.
    await this.assertIncomingRequestSecretCanTurnOn(updateBy);

    // The postmortem statuses that keep an incident are the project's own.
    await this.assertKeptPostmortemStatusesAreTheProjects(updateBy);

    // Project-admin signal shares can only subdivide the project's daily limits.
    await this.assertProjectSignalSharesWithinProject(updateBy);

    // Telemetry retention settings cannot exceed the server or project maximum.
    if (!updateBy.props.isRoot) {
      await this.assertProjectTelemetryRetentionWithinLimit(updateBy);
    }

    if (IsBillingEnabled) {
      if (
        updateBy.data.paymentProviderPlanId &&
        !updateBy.props.ignoreHooks &&
        !updateBy.props.isRoot
      ) {
        throw new BadDataException(
          "Project plan cannot be updated directly. Please use the change plan API.",
        );
      }
    }

    const carryForward: ProjectUpdateCarryForward = {
      projectsServedBefore: await this.readProjectsServedBefore(updateBy),
    };

    return { updateBy, carryForward: carryForward };
  }

  /*
   * Unblocked, or a subscription status written that is served: which of the
   * projects the update writes are served before it, so onUpdateSuccess
   * makes the probe work of each it serves again due now
   * (ProjectsServedAgain, #12697). Null for any other write, which reads
   * nothing.
   */
  private async readProjectsServedBefore(
    updateBy: UpdateBy<Model>,
  ): Promise<Set<string> | null> {
    if (!ProjectsServedAgain.mayServeAgain(updateBy.data)) {
      return null;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    return await ProjectsServedAgain.readServed(
      projects
        .map((project: Model): ObjectID | undefined => {
          return project.id || undefined;
        })
        .filter((projectId: ObjectID | undefined): projectId is ObjectID => {
          return Boolean(projectId);
        }),
    );
  }

  /*
   * Turning on a project's public note approval needs an approval step
   * that names somebody (PublicNoteApprovalPolicy.assertCanTurnOn): read
   * only when the write turns one of its switches on, for the projects the
   * update writes - the ones its caller may write, in its own window - with
   * the update held to them, so no project is turned on that was not
   * checked, and none the update does not write is asked about.
   */
  /*
   * Require Incoming Request Secret (issue #7526) refuses every request to the
   * project's Incoming Request monitors that sends none of its incoming
   * request secrets. Turned on with no secret, it would refuse every request
   * at once - every heartbeat monitor going offline together - so it turns on
   * only once the project has a secret for its senders to send, and one that
   * covers some monitor (a secret limited to monitors or labels, issue #8501,
   * may name none).
   */
  /*
   * The postmortem statuses that keep an incident from the incident
   * retention (keepIncidentsInPostmortemStatusIds, issue #6945) must be
   * statuses of each project the update writes - read for the projects the
   * caller may write, with the update held to them - so no project keeps
   * its incidents by another project's status, or by one that does not
   * exist. The list's shape was checked by applyResolvedRecordRetentionRules.
   */
  private async assertKeptPostmortemStatusesAreTheProjects(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const statusIds: Array<string> | undefined = readKeptPostmortemStatusIds(
      updateBy.data.keepIncidentsInPostmortemStatusIds,
    );

    if (!statusIds) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      const found: number = (
        await IncidentPostmortemStatusService.countBy({
          query: {
            projectId: project.id,
            _id: QueryHelper.any(statusIds),
          },
          props: {
            isRoot: true,
          },
        })
      ).toNumber();

      if (found !== statusIds.length) {
        throw new BadDataException(
          KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE,
        );
      }
    }
  }

  private async assertProjectSignalSharesWithinProject(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const updateData: Record<string, unknown> =
      updateBy.data as unknown as Record<string, unknown>;

    if (!isTelemetryIngestionBudgetProjectShareColumnTouched(updateData)) {
      return;
    }

    const hasNumericShare: boolean =
      TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES.some(
        (column: string): boolean => {
          return typeof updateData[column] === "number";
        },
      );

    if (!hasNumericShare) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      await TelemetryIngestionBudgetValidation.assertProjectSignalSharesWithinProject(
        {
          projectId: project.id,
          patch: updateData,
        },
      );
    }
  }

  private async assertProjectTelemetryRetentionWithinLimit(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const updateData: Record<string, unknown> =
      updateBy.data as unknown as Record<string, unknown>;

    if (
      updateData["defaultTelemetryRetentionInDays"] === undefined &&
      updateData["telemetryRetentionConfig"] === undefined
    ) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      await TelemetryRetentionLimits.assertProjectTelemetryRetentionWithinLimit(
        {
          projectId: project.id,
          patch: updateData,
        },
      );
    }
  }

  private async assertIncomingRequestSecretCanTurnOn(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (updateBy.data.requireIncomingRequestSecret !== true) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      const secretCount: number =
        await IncomingRequestSecretService.countSecretsOfProject(project.id);

      if (secretCount < 1) {
        throw new BadDataException(
          NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE,
        );
      }

      /*
       * Secrets limited to some monitors (issue #8501) that name none cover
       * nothing: requiring one then refuses every request just the same.
       */
      const coveringCount: number =
        await IncomingRequestSecretService.countCoveringSecretsOfProject(
          project.id,
        );

      if (coveringCount < 1) {
        throw new BadDataException(NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE);
      }
    }
  }

  private async assertPublicNoteApprovalCanTurnOn(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (
      updateBy.data.requireApprovalForIncidentPublicNotes !== true &&
      updateBy.data.requireApprovalForScheduledMaintenancePublicNotes !== true
    ) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    await PublicNoteApprovalPolicy.assertCanTurnOn({
      projectIds: projects
        .map((project: Model): ObjectID | undefined => {
          return project.id || undefined;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
      written: {
        requireApprovalForIncidentPublicNotes:
          updateBy.data.requireApprovalForIncidentPublicNotes,
        requireApprovalForScheduledMaintenancePublicNotes:
          updateBy.data.requireApprovalForScheduledMaintenancePublicNotes,
      },
    });
  }

  /*
   * Turning on "Require an on-call policy when declaring an incident" (#11488)
   * needs at least one active (unarchived) on-call policy in each project
   * being updated: with none, nobody could declare open incidents by hand.
   */
  private async assertRequireOnCallPolicyWhenDeclaringIncidentCanTurnOn(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (updateBy.data.requireOnCallPolicyWhenDeclaringIncident !== true) {
      return;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    await IncidentOnCallPolicyRequirementReader.assertCanTurnOn({
      projectIds: projects
        .map((project: Model): ObjectID | undefined => {
          return project.id || undefined;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
      written: {
        requireOnCallPolicyWhenDeclaringIncident:
          updateBy.data.requireOnCallPolicyWhenDeclaringIncident,
      },
    });
  }

  /*
   * The last steps before an update is written, once the caller has passed
   * every permission check:
   *
   *   - writing Require SSO to Sign In on, or naming the provider the
   *     project requires - turning it on, or saving back the rule it has -
   *     needs an SSO provider that signs people in to the project
   *     (Utils/SsoRequirementChanges). Checked under the project's lock -
   *     and, when the project would rely on more than its own providers that
   *     are on, the lock on the server's sign-in rules - held until the
   *     write is done (onUpdateSuccess) or fails (onUpdateError, a charge
   *     below that fails included), and before anything is charged below.
   *     An update that names its projects by a filter writes only the
   *     projects read under those locks;
   *   - turning auto recharge on charges at once (chargeAutoRechargeTurnedOn);
   *   - last, right before the write, the locks of the check are kept once
   *     more, and kept alive while it is written. One lost by now - the
   *     charge took long, or Valkey lost it - is taken again and the check
   *     run again under it: the write is refused only when the lock cannot
   *     be taken or the check now fails, never for the time the charge took
   *     (SsoRequirementChanges.beforeWrite). A charge made already stays:
   *     the balance it bought is credited in its own write.
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await this.checkNumbersStartAboveHighest(updateBy);

    await this.stampSecurityCaseAiOnItsOwn(updateBy);

    await this.checkSecurityCaseAiHoldPriority(updateBy);

    await SsoRequirementChanges.beforeProjectUpdate({ updateBy });

    // What the rules are now, so a write that asks for less is told only where it changes one.
    await SsoRequirementChanges.rememberProjectRulesBefore(updateBy);

    await this.chargeAutoRechargeTurnedOn(updateBy);

    await SsoRequirementChanges.beforeWrite(updateBy);
  }

  /*
   * A start of numbers that an update changes must be above the highest
   * number its kind has given out, in every project the update writes, so
   * a number is never given twice (Utils/Project/NextNumber). Checked
   * against the counters of the very rows the update writes, once the
   * caller may make it - so the refusal, which names the highest number, is
   * never an answer to someone who may not change the project - and before
   * anything else the update sets off.
   *
   * A start sent as it is stored is no change: Terraform sends every value
   * it holds on each apply, and a start the records have since passed must
   * not fail it. Clearing a start is always allowed: the numbers then carry
   * on from the highest one used.
   *
   * A record created between this check and the write takes the one after
   * the counter at the least, as every record does (takeNextNumber), so it
   * never takes a number already used: a start only ever moves the numbers
   * on.
   */
  private async checkNumbersStartAboveHighest(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const values: Record<string, unknown> = updateBy.data as Record<
      string,
      unknown
    >;

    const changing: Array<NumberedRecordKindInfo> =
      NUMBERED_RECORD_KINDS.filter((info: NumberedRecordKindInfo): boolean => {
        return (
          values[info.startsAtColumn] !== undefined &&
          values[info.startsAtColumn] !== null
        );
      });

    if (changing.length === 0) {
      return;
    }

    const select: Record<string, boolean> = { _id: true };

    for (const info of changing) {
      select[info.counterColumn] = true;
      select[info.startsAtColumn] = true;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      select as Select<Model>,
    );

    for (const project of projects) {
      const row: Record<string, unknown> = project as unknown as Record<
        string,
        unknown
      >;

      for (const info of changing) {
        const startsAt: number | null = NextNumberUtil.toStoredNumber(
          values[info.startsAtColumn],
        );

        if (
          startsAt === null ||
          startsAt === NextNumberUtil.toStoredNumber(row[info.startsAtColumn])
        ) {
          continue;
        }

        const highestNumber: number =
          NextNumberUtil.toStoredNumber(row[info.counterColumn]) || 0;

        if (startsAt <= highestNumber) {
          throw new BadDataException(
            NextNumberUtil.getNotAboveHighestError({
              kind: info.kind,
              highestNumber: highestNumber,
            }),
          );
        }
      }
    }
  }

  /*
   * WHO LET ONEUPTIME AI CONTAIN ON ITS OWN (#10352). Setting Edge,
   * Accounts or Hosts of a project's Security Case AI settings to On its own
   * lets OneUptime AI block an address, suspend a user or isolate a host
   * without asking anyone: what a playbook's containment step does with
   * Needs Approval off, so it takes the same authority - a Security Admin's,
   * which Project Owners and Admins hold too
   * (TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS) - and is stamped with who
   * did it and when (securityCaseAiOnItsOwnStamps), as such a step is.
   * Every containment step OneUptime AI then runs without asking carries
   * that stamp. Setting one back to Ask or Off takes its stamp away.
   *
   * Edge counts as On its own only once it is stamped
   * (getEdgeOnItsOwnClearance): the stamp is the Security Admin's
   * confirmation the setting asks for, given in the dialog that sets it.
   *
   * A mode sent as it is stored is no change: Terraform sends every value
   * on each apply, and its stamp stays as it was. Read once the caller has
   * passed every permission check, for the rows the update writes.
   */
  private async stampSecurityCaseAiOnItsOwn(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const values: Record<string, unknown> = updateBy.data as Record<
      string,
      unknown
    >;

    const changing: Array<SecurityCaseAiArea> =
      SECURITY_CASE_AI_CONTAINMENT_AREAS.filter(
        (area: SecurityCaseAiArea): boolean => {
          return values[SECURITY_CASE_AI_MODE_COLUMNS[area]] !== undefined;
        },
      );

    if (changing.length === 0) {
      return;
    }

    const select: Record<string, boolean> = {
      _id: true,
      [SECURITY_CASE_AI_STAMPS_COLUMN]: true,
    };

    for (const area of changing) {
      select[SECURITY_CASE_AI_MODE_COLUMNS[area]] = true;
    }

    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      select as Select<Model>,
    );

    if (projects.length === 0) {
      return;
    }

    // One project's stamps are written with its own update.
    if (projects.length > 1) {
      throw new BadDataException(
        "Change what OneUptime AI may do on security cases one project at a time.",
      );
    }

    const project: Record<string, unknown> = projects[0] as unknown as Record<
      string,
      unknown
    >;
    const stored: SecurityCaseAiOnItsOwnStamps =
      readSecurityCaseAiOnItsOwnStamps(project[SECURITY_CASE_AI_STAMPS_COLUMN]);
    const next: SecurityCaseAiOnItsOwnStamps = { ...stored };
    let isChanged: boolean = false;

    for (const area of changing) {
      const column: string = SECURITY_CASE_AI_MODE_COLUMNS[area];
      const isOnItsOwn: boolean =
        values[column] === SecurityCaseAiMode.OnItsOwn;

      if (!isOnItsOwn) {
        if (next[area]) {
          delete next[area];
          isChanged = true;
        }
        continue;
      }

      // Already on its own and stamped: sent again as it is stored.
      if (project[column] === SecurityCaseAiMode.OnItsOwn && next[area]) {
        continue;
      }

      if (
        !(
          Boolean(updateBy.props.isRoot || updateBy.props.isMasterAdmin) ||
          CallerPermission.holdsAnyOf(
            updateBy.props,
            TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS,
          )
        )
      ) {
        throw new NotAuthorizedException(
          SECURITY_CASE_AI_ON_ITS_OWN_REFUSED_MESSAGE,
        );
      }

      next[area] = {
        ...(updateBy.props.userId
          ? { byUserId: updateBy.props.userId.toString() }
          : {}),
        at: OneUptimeDate.getCurrentDate().toISOString(),
      };
      isChanged = true;
    }

    if (isChanged) {
      values[SECURITY_CASE_AI_STAMPS_COLUMN] = next as unknown as JSONObject;
    }
  }

  /*
   * Turning auto recharge on tops the balance up at once when it is already
   * below the threshold - the SMS and call balance, and the AI credits alike.
   * A charge is never made for a change that is refused, so it is made here:
   * once the caller has passed every permission check (the auto recharge
   * columns need Manage Billing), for the projects the update is narrowed to
   * - and still before the write, so a charge that fails (no card, say)
   * refuses the change, as it always has for SMS and calls.
   *
   * The charge is the caller's own, as Add to Balance is: a failure is told
   * to them by the refusal, which the Dashboard's dialog, the API and
   * Terraform show. The owners are not emailed that Auto Recharge failed -
   * it is still off, or as it was - and Auto Recharge does not wait an hour
   * before its next try for it (#11090).
   */
  private async chargeAutoRechargeTurnedOn(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (
      !IsBillingEnabled ||
      (!updateBy.data.enableAutoRechargeSmsOrCallBalance &&
        !updateBy.data.enableAutoRechargeAiBalance)
    ) {
      return;
    }

    // The same rows, and the same window of them, the update writes.
    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
      },
    );

    for (const project of projects) {
      if (!project.id) {
        continue;
      }

      /*
       * Saving Auto Recharge is somebody trying the card on purpose, so it
       * is tried at once, whatever failed before (ignoreRecentFailure), for
       * both balances alike - and what fails is theirs (the change given).
       */
      if (updateBy.data.enableAutoRechargeSmsOrCallBalance) {
        await NotificationService.rechargeIfBalanceIsLow(project.id, {
          enableAutoRechargeSmsOrCallBalance: true,
          autoRechargeSmsOrCallByBalanceInUSD: updateBy.data
            .autoRechargeSmsOrCallByBalanceInUSD as number | undefined,
          autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD: updateBy.data
            .autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD as
            | number
            | undefined,
          ignoreRecentFailure: true,
        });
      }

      /*
       * AI credits used to wait for an AI call to run out first - and a call
       * cannot run on used-up credits. Saving Auto Recharge is somebody
       * trying the card on purpose, so a recent failure does not hold it
       * back (AIBillingService).
       */
      if (updateBy.data.enableAutoRechargeAiBalance) {
        await AIBillingService.rechargeIfBalanceIsLow(project.id, {
          enableAutoRechargeAiBalance: true,
          autoAiRechargeByBalanceInUSD: updateBy.data
            .autoAiRechargeByBalanceInUSD as number | undefined,
          autoRechargeAiWhenCurrentBalanceFallsInUSD: updateBy.data
            .autoRechargeAiWhenCurrentBalanceFallsInUSD as number | undefined,
          ignoreRecentFailure: true,
        });
      }
    }
  }

  /*
   * The invoice details the payment provider holds follow the project's once
   * an update of them has been made - so after every permission check (they
   * need Manage Billing) and only for the projects the update wrote. The
   * provider is sent what the project now holds. A failure is logged and
   * does not undo the update.
   */
  private async syncInvoiceDetailsToPaymentProvider(
    updateData: Record<string, unknown>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<void> {
    const invoiceDetailColumns: Array<string> = [
      "businessDetails",
      "businessDetailsCountry",
      "financeAccountingEmail",
      "sendInvoicesByEmail",
    ];

    if (
      !IsBillingEnabled ||
      !invoiceDetailColumns.some((column: string): boolean => {
        return updateData[column] !== undefined;
      })
    ) {
      return;
    }

    for (const projectId of updatedItemIds) {
      try {
        const project: Model | null = await this.findOneById({
          id: projectId,
          select: {
            paymentProviderCustomerId: true,
            businessDetails: true,
            businessDetailsCountry: true,
            financeAccountingEmail: true,
            sendInvoicesByEmail: true,
          },
          props: { isRoot: true },
        });

        if (!project?.paymentProviderCustomerId) {
          logger.debug(
            `[Invoice Email] No paymentProviderCustomerId found, skipping Stripe sync`,
          );
          continue;
        }

        await BillingService.updateCustomerBusinessDetails(
          project.paymentProviderCustomerId,
          project.businessDetails || "",
          project.businessDetailsCountry || null,
          project.financeAccountingEmail || null,
          project.sendInvoicesByEmail ?? null,
        );

        logger.debug(
          `[Invoice Email] Successfully synced billing details to Stripe for customer ${project.paymentProviderCustomerId}`,
        );
      } catch (err) {
        logger.error(
          `[Invoice Email] Failed to update Stripe customer business details: ${err}`,
          { projectId: projectId.toString() } as LogAttributes,
        );
      }
    }
  }

  /*
   * Audit logging is an Enterprise feature (EnterpriseFeature.AuditLogs), but
   * its settings are ordinary Project columns, gated only by the plan when
   * billing is on. Without billing, switching audit logging on - or widening
   * it: recording system events too, keeping entries longer - needs a license
   * that includes audit logs, like creating or changing any other enterprise
   * configuration. On the Community Edition it is refused.
   *
   * Never refused: switching it off or narrowing it (an administrator must
   * always be able to record less), a write that keeps a project's settings
   * as they are (the settings form sends every field), internal root writes,
   * and anything when billing is on, where the plan gates apply. Whether
   * entries are recorded at all is decided per entry by the recorder
   * (EnterpriseEdition.isFeatureActive(AuditLogs)): recording stops while a
   * self-hosted license is lapsed and resumes when it is renewed.
   *
   * The current settings are loaded only when the write could widen them and
   * the license does not allow it.
   */
  @CaptureSpan()
  public async assertAuditLogSettingsChangeIsLicensed(data: {
    requested: Record<string, unknown>;
    props: DatabaseCommonInteractionProps;
    // The settings the write replaces, one entry per project it writes.
    loadCurrentSettings: () => Promise<Array<StoredProjectAuditLogSettings>>;
  }): Promise<void> {
    if (IsBillingEnabled || data.props.isRoot) {
      return;
    }

    if (!widensAuditLogging(data.requested, NARROWEST_AUDIT_LOG_SETTINGS)) {
      return;
    }

    if (
      await EnterpriseEdition.isFeatureAvailable(EnterpriseFeature.AuditLogs)
    ) {
      return;
    }

    const currentSettings: Array<StoredProjectAuditLogSettings> =
      await data.loadCurrentSettings();

    const widens: boolean = currentSettings.some(
      (current: StoredProjectAuditLogSettings): boolean => {
        return widensAuditLogging(data.requested, current);
      },
    );

    if (!widens) {
      return;
    }

    // Throws the Community Edition or the license message, as the case may be.
    await EnterpriseEdition.assertFeatureAvailable(EnterpriseFeature.AuditLogs);
  }

  /*
   * The audit settings of the projects an update matches, limited to the
   * projects the caller belongs to (every project for a master admin). This
   * runs in onBeforeUpdate, before the permission check: a refusal that
   * depended on another project's settings would disclose them, and a write
   * to a project the caller does not belong to is refused by the permission
   * check that follows anyway.
   */
  private async findAuditLogSettingsInCallerScope(data: {
    updateBy: UpdateBy<Model>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<StoredProjectAuditLogSettings>> {
    // The projects the update writes, and the update held to them.
    const projects: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      data.updateBy,
      {
        _id: true,
        enableAuditLogs: true,
        storeSystemEventsInAuditLogs: true,
        auditLogsRetentionInDays: true,
      },
    );

    const callerProjectIds: Array<string> = data.props.isMasterAdmin
      ? []
      : [
          ...(data.props.tenantId ? [data.props.tenantId] : []),
          ...(data.props.userGlobalAccessPermission?.projectIds || []),
        ].map((projectId: ObjectID): string => {
          return projectId.toString();
        });

    return projects
      .filter((project: Model): boolean => {
        return (
          Boolean(data.props.isMasterAdmin) ||
          callerProjectIds.includes(String(project._id))
        );
      })
      .map((project: Model): StoredProjectAuditLogSettings => {
        return {
          enableAuditLogs: project.enableAuditLogs,
          storeSystemEventsInAuditLogs: project.storeSystemEventsInAuditLogs,
          auditLogsRetentionInDays: project.auditLogsRetentionInDays,
        };
      });
  }

  /*
   * A marketplace-billed project's plan change: the plan columns, and
   * everything a plan change tells people. No card is charged - the
   * marketplace bills the new plan's per-user price from the next hourly
   * usage report on.
   */
  private async changeMarketplaceBilledPlan(data: {
    project: Model;
    paymentProviderPlanId: string;
  }): Promise<void> {
    const project: Model = data.project;

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(
        data.paymentProviderPlanId,
        getAllEnvVars(),
      );

    if (!plan) {
      throw new BadDataException(
        getUnknownPlanMessage(
          SubscriptionPlan.getSubscriptionPlans(getAllEnvVars()).map(
            (subscriptionPlan: SubscriptionPlan): string => {
              return subscriptionPlan.getName();
            },
          ),
        ),
      );
    }

    await this.updateOneById({
      id: project.id!,
      data: {
        paymentProviderPlanId: data.paymentProviderPlanId,
        planName: plan.getName() as PlanType,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    this.forgetCurrentPlan(project.id!);
    await PayAsYouGoBillingService.invalidate(project.id!);

    await PlanDowngradeOwnerNotice.notifyIfStopped({
      projectId: project.id!,
      fromPlanId: project.paymentProviderPlanId,
      toPlanId: data.paymentProviderPlanId,
    });

    this.capturePlanChangeAnalytics({
      project: project,
      newPlan: plan,
      newPlanId: data.paymentProviderPlanId,
      seats: await TeamMemberService.getUniqueTeamMemberCountInProject(
        project.id!,
      ),
    });

    await this.sendSubscriptionChangeWebhookSlackNotification(project.id!);

    /*
     * The marketplace billing in the enterprise module hears of it: on
     * Vercel the plan is the resource's billing plan, which the team sees in
     * its Vercel dashboard, and it follows a change made here. Never fails
     * the change - the marketplace is told best effort.
     */
    const billingHooks: ProjectBillingHooks | null =
      EnterpriseEdition.getProjectBillingHooks();

    if (billingHooks && project.billingMarketplace) {
      try {
        await billingHooks.afterMarketplacePlanChange({
          projectId: project.id!,
          billingMarketplace: project.billingMarketplace,
          paymentProviderPlanId: data.paymentProviderPlanId,
        });
      } catch (err) {
        logger.error(err);
      }
    }
  }

  /*
   * A cloud marketplace now bills this project (a buyer linked their
   * marketplace purchase to it - MarketplacePurchases.linkToProject, in the
   * enterprise module).
   *
   * Its card subscriptions are cancelled with a final invoice, so what they
   * already owe - metered usage not yet invoiced, less the unused part of the
   * seats paid in advance - is settled once, and nothing is billed twice from
   * here on. The card customer stays, with its invoice history. The project's
   * subscription columns then follow the marketplace purchase.
   */
  @CaptureSpan()
  public async moveBillingToMarketplace(data: {
    projectId: ObjectID;
    marketplace: CloudMarketplace;
    status: MarketplaceSubscriptionStatus;
  }): Promise<void> {
    const project: Model | null = await this.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        getProjectGoneMessage(data.projectId.toString()),
      );
    }

    for (const subscriptionId of [
      project.paymentProviderSubscriptionId,
      project.paymentProviderMeteredSubscriptionId,
    ]) {
      if (subscriptionId) {
        await BillingService.cancelSubscriptionWithFinalInvoice(subscriptionId);
      }
    }

    const subscriptionStatus: SubscriptionStatus =
      MarketplaceSubscriptionStatusUtil.toProjectSubscriptionStatus(
        data.status,
      );

    const updateData: QueryDeepPartialEntity<Model> = {
      billingMarketplace: data.marketplace,
      paymentProviderSubscriptionId: null,
      paymentProviderMeteredSubscriptionId: null,
      paymentProviderSubscriptionStatus: subscriptionStatus,
      paymentProviderMeteredSubscriptionStatus: subscriptionStatus,
    } as QueryDeepPartialEntity<Model>;

    // A project the move serves again has its probe work made due now (#12697).
    const servedBefore: Set<string> | null =
      await ProjectsServedAgain.readServedBefore([data.projectId], updateData);

    await this.updateOneById({
      id: data.projectId,
      data: updateData,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    await ProjectsServedAgain.resume({
      projectIds: [data.projectId],
      servedBefore: servedBefore,
    });

    this.forgetCurrentPlan(data.projectId);
    await PayAsYouGoBillingService.invalidate(data.projectId);

    await this.sendSubscriptionChangeWebhookSlackNotification(data.projectId);
  }

  /*
   * A marketplace-billed project follows its purchase: active while the
   * marketplace bills it, unpaid while the marketplace has suspended it,
   * cancelled once it has ended. Every check that decides whether a project
   * is served reads these two columns (SubscriptionStatusUtil), so a
   * marketplace project is held to exactly the same rules as a card-billed
   * one.
   */
  @CaptureSpan()
  public async setMarketplaceBillingStatus(data: {
    projectId: ObjectID;
    status: MarketplaceSubscriptionStatus;
  }): Promise<void> {
    const project: Model | null = await this.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        billingMarketplace: true,
      },
      props: {
        isRoot: true,
      },
    });

    // Only a project the marketplace bills: a card-billed one keeps its card's status.
    if (!project || !project.billingMarketplace) {
      return;
    }

    const subscriptionStatus: SubscriptionStatus =
      MarketplaceSubscriptionStatusUtil.toProjectSubscriptionStatus(
        data.status,
      );

    const updateData: QueryDeepPartialEntity<Model> = {
      paymentProviderSubscriptionStatus: subscriptionStatus,
      paymentProviderMeteredSubscriptionStatus: subscriptionStatus,
    };

    /*
     * A purchase the marketplace bills again serves the project again: its
     * probe work is made due now (#12697).
     */
    const servedBefore: Set<string> | null =
      await ProjectsServedAgain.readServedBefore([data.projectId], updateData);

    await this.updateOneById({
      id: data.projectId,
      data: updateData,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    await ProjectsServedAgain.resume({
      projectIds: [data.projectId],
      servedBefore: servedBefore,
    });

    this.forgetCurrentPlan(data.projectId);
    await PayAsYouGoBillingService.invalidate(data.projectId);

    await this.sendSubscriptionChangeWebhookSlackNotification(data.projectId);
  }

  @CaptureSpan()
  public async changePlan(params: {
    projectId: ObjectID;
    paymentProviderPlanId: string;
    endTrialAt?: Date | null;
    /*
     * False only when a master admin moves the project from the Admin
     * Dashboard (ProjectAPI's admin-change-plan): the customer need not have
     * a payment method on file. A customer's own change always does.
     */
    requirePaymentMethod?: boolean | undefined;
  }): Promise<void> {
    if (!IsBillingEnabled) {
      throw new BadDataException(ProjectBillingRefusals.billingNotEnabled);
    }

    const project: Model | null = await this.findOneById({
      id: params.projectId,
      select: {
        _id: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderSubscriptionSeats: true,
        paymentProviderPlanId: true,
        trialEndsAt: true,
        paymentProviderCustomerId: true,
        billingMarketplace: true,
        createdOwnerEmail: true,
        /*
         * The full attribution set, not just the three UTMs the analytics
         * properties carry: the outbound plan-change conversion is the only
         * place the campaign that won a customer is ever reported, and a
         * column left unselected reaches the receiver as empty rather than as
         * an error.
         */
        utmSource: true,
        utmMedium: true,
        utmCampaign: true,
        utmTerm: true,
        utmContent: true,
        utmId: true,
        utmSourcePlatform: true,
        utmCreativeFormat: true,
        utmMarketingTactic: true,
        gadSource: true,
        gadCampaignId: true,
        utmUrl: true,
        clickIds: true,
        firstTouchAttribution: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        getProjectGoneMessage(params.projectId.toString()),
      );
    }

    /*
     * A marketplace bills this project: there is no card subscription to
     * move, and the new plan's price reaches the bill through the hourly
     * usage report (MarketplaceUsageReporter).
     */
    if (project.billingMarketplace) {
      await this.changeMarketplaceBilledPlan({
        project: project,
        paymentProviderPlanId: params.paymentProviderPlanId,
      });
      return;
    }

    if (!project.paymentProviderSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noSubscription);
    }

    if (!project.paymentProviderMeteredSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noUsageSubscription);
    }

    // Check if customer has payment methods before attempting to change plan
    if (!project.paymentProviderCustomerId) {
      throw new BadDataException(ProjectBillingRefusals.noCustomer);
    }

    const requirePaymentMethod: boolean = params.requirePaymentMethod !== false;

    if (requirePaymentMethod) {
      const hasPaymentMethods: boolean = await BillingService.hasPaymentMethods(
        project.paymentProviderCustomerId,
      );

      if (!hasPaymentMethods) {
        throw new BadDataException(Errors.BillingService.NO_PAYMENTS_METHODS);
      }
    }

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(
        params.paymentProviderPlanId,
        getAllEnvVars(),
      );

    if (!plan) {
      throw new BadDataException(
        getUnknownPlanMessage(
          SubscriptionPlan.getSubscriptionPlans(getAllEnvVars()).map(
            (subscriptionPlan: SubscriptionPlan): string => {
              return subscriptionPlan.getName();
            },
          ),
        ),
      );
    }

    let seats: number | undefined = project.paymentProviderSubscriptionSeats;

    if (!seats || seats <= 0) {
      seats = await TeamMemberService.getUniqueTeamMemberCountInProject(
        project.id!,
      );
    }

    logger.debug(
      `Changing plan for project ${project.id?.toString()} to ${plan.getName()} with seats ${seats}`,
      { projectId: project.id?.toString() } as LogAttributes,
    );

    const endTrialAt: Date | undefined =
      params.endTrialAt !== undefined
        ? params.endTrialAt || undefined
        : project.trialEndsAt || undefined;

    const subscription: {
      subscriptionId: string;
      meteredSubscriptionId: string;
      trialEndsAt?: Date | undefined;
      subscriptionIdsPendingCancellation: Array<string>;
    } = await BillingService.changePlan({
      projectId: project.id!,
      subscriptionId: project.paymentProviderSubscriptionId,
      meteredSubscriptionId: project.paymentProviderMeteredSubscriptionId,
      serverMeteredPlans: MeteredPlanUtil.getAllMeteredPlans(),
      newPlan: plan,
      quantity: seats,
      isYearly: plan.getYearlyPlanId() === params.paymentProviderPlanId,
      endTrialAt: endTrialAt,
      requirePaymentMethod: requirePaymentMethod,
    });

    const subscriptionState: SubscriptionStatus | null =
      await this.findSubscriptionStatus(subscription.subscriptionId);

    const meteredSubscriptionState: SubscriptionStatus | null =
      await this.findSubscriptionStatus(subscription.meteredSubscriptionId);

    const updateData: QueryDeepPartialEntity<Model> = {
      paymentProviderPlanId: params.paymentProviderPlanId,
      paymentProviderSubscriptionId: subscription.subscriptionId,
      paymentProviderMeteredSubscriptionId: subscription.meteredSubscriptionId,
      paymentProviderSubscriptionSeats: seats,
      planName: SubscriptionPlan.getPlanType(
        params.paymentProviderPlanId,
        getAllEnvVars(),
      ),
    };

    /*
     * The payment provider's trial date wins over the one sent, as in
     * reactiveSubscription, and the column is left alone when there is no
     * trial to record. Stamping the moment of the change on a project that
     * never had a trial - one created on Free - made the Admin Dashboard show
     * a trial that ended at the upgrade.
     *
     * The exception is a row still claiming a future trial the payment
     * provider no longer has, which only a caller passing endTrialAt: null
     * can leave behind. That trial is closed now, so the row never claims a
     * trial Stripe does not have.
     */
    const newTrialEndsAt: Date | undefined =
      subscription.trialEndsAt || endTrialAt;

    if (newTrialEndsAt) {
      updateData.trialEndsAt = newTrialEndsAt;
    } else if (
      project.trialEndsAt &&
      OneUptimeDate.isInTheFuture(project.trialEndsAt)
    ) {
      updateData.trialEndsAt = OneUptimeDate.getCurrentDate();
    }

    if (meteredSubscriptionState) {
      updateData.paymentProviderMeteredSubscriptionStatus =
        meteredSubscriptionState;
    }

    if (subscriptionState) {
      updateData.paymentProviderSubscriptionStatus = subscriptionState;
    }

    /*
     * A plan bought for a project whose subscriptions had lapsed serves it
     * again: its probe work is made due now (#12697).
     */
    const servedBefore: Set<string> | null =
      await ProjectsServedAgain.readServedBefore([project.id!], updateData);

    await this.updateOneById({
      id: project.id!,
      data: updateData,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    await ProjectsServedAgain.resume({
      projectIds: [project.id!],
      servedBefore: servedBefore,
    });

    /*
     * The new plan applies to the next request: what the project's API keys
     * and SCIM connections may do turns on it (PlanCutoffCredentialAccess).
     */
    this.forgetCurrentPlan(project.id!);

    /*
     * And whether it may incur usage charges turns on it too: every server
     * works that out again (#12353), rather than keeping the old plan's
     * answer for as long as it keeps an answer.
     */
    await PayAsYouGoBillingService.invalidate(project.id!);

    /*
     * Raised after the row is written, because the row is what makes these ids
     * unreachable: it now carries the replacements.
     */
    this.alertOnSubscriptionsPendingCancellation({
      projectId: project.id!,
      subscriptionIds: subscription.subscriptionIdsPendingCancellation,
    });

    /*
     * A move below the plan the project's API keys or SCIM connections need
     * stops them; its owners are told once, now, what stopped. Never throws.
     */
    await PlanDowngradeOwnerNotice.notifyIfStopped({
      projectId: project.id!,
      fromPlanId: project.paymentProviderPlanId,
      toPlanId: params.paymentProviderPlanId,
    });

    this.capturePlanChangeAnalytics({
      project: project,
      newPlan: plan,
      newPlanId: params.paymentProviderPlanId,
      seats: seats,
    });

    await this.sendSubscriptionChangeWebhookSlackNotification(project.id!);
  }

  /*
   * Reads a subscription's status back, and gives up rather than throwing.
   *
   * This sits between a plan change returning and the project row being
   * written, and that write is what records the subscription ids the plan
   * change produced. A replacement already exists at the payment provider and
   * is already billing by this point, and the row is the only thing in
   * OneUptime that will ever point at it - so a rate limit or a dropped
   * connection reading a status back must not be what stops it being written
   * down. Worse than the missing status: reactivation is retried from
   * BillingInvoiceService whenever the customer's invoices look settled, so a
   * row left pointing at the old id mints another live subscription every
   * time it runs.
   *
   * The status columns are kept in step by Stripe's webhook and reconciled
   * daily by PaymentProvider:CheckSubscriptionStatus (#12352), so leaving one
   * behind costs at most a day of staleness. Losing the id costs a
   * subscription nobody can find.
   */
  private async findSubscriptionStatus(
    subscriptionId: string,
  ): Promise<SubscriptionStatus | null> {
    try {
      return await BillingService.getSubscriptionStatus(subscriptionId);
    } catch (err) {
      logger.error(err, { subscriptionId } as LogAttributes);
      return null;
    }
  }

  /*
   * Raises the subscriptions a plan change replaced but could not cancel.
   *
   * The project row now carries the replacement ids, so these ones exist
   * nowhere in OneUptime any more. They were not billing when the plan change
   * read them and the cancel has already been retried, so this is a loose end
   * rather than a double charge - but it is one nobody will find on their own,
   * which is why the ids travel with the alert instead of only reaching a log
   * line. The replacements also carry them in their payment-provider metadata,
   * as replacedSubscriptionId.
   *
   * Called once the plan change has already been applied and written down, so
   * nothing in here is allowed to throw, and nothing in here is allowed to
   * hold the response open either: failing - or being slow - to raise a loose
   * end must not turn a plan change that worked into one the caller is told
   * failed, or one that never comes back.
   */
  private alertOnSubscriptionsPendingCancellation(data: {
    projectId: ObjectID;
    subscriptionIds: Array<string>;
  }): void {
    if (!data.subscriptionIds || data.subscriptionIds.length === 0) {
      return;
    }

    logger.error(
      `Could not cancel subscriptions replaced by a plan change for project ${data.projectId.toString()}. They are still open at the payment provider and have to be cancelled by hand: ${data.subscriptionIds.join(
        ", ",
      )}`,
      {
        projectId: data.projectId.toString(),
      } as LogAttributes,
    );

    if (!NotificationSlackWebhookOnSubscriptionUpdate) {
      return;
    }

    /*
     * Delivery is deliberately not awaited. SlackUtil retries three times
     * with exponential backoff and sets no HTTP timeout, so awaiting it would
     * let a webhook that hangs hold the plan-change response open with it -
     * for a message whose contents are already on the error log above. Same
     * shape as sendSubscriptionChangeWebhookSlackNotification below. Posting
     * never throws (OperatorSlackNotice.post); writing the message is kept
     * from throwing here too.
     */
    try {
      void OperatorSlackNotice.post({
        webhookUrl: NotificationSlackWebhookOnSubscriptionUpdate,
        text: OperatorSlackNotice.getSubscriptionsPendingCancellationText({
          projectId: data.projectId,
          subscriptionIds: data.subscriptionIds,
        }),
        about: "subscriptions a plan change could not cancel",
        projectId: data.projectId,
      });
    } catch (error) {
      logger.error(
        `Could not write the Slack message for subscriptions a plan change could not cancel: ${error}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * Pushes a project's trial end date out to a new date, in the payment
   * provider first and then on the project row.
   *
   * The payment provider is the source of truth for what the customer is
   * actually charged, so it is updated first: if Stripe rejects the change
   * the project row keeps its old trial date rather than showing the customer
   * a trial that is not really there.
   */
  @CaptureSpan()
  public async extendTrial(params: {
    projectId: ObjectID;
    trialEndsAt: Date;
    extendedByUserId?: ObjectID | undefined;
    voidOpenInvoices?: boolean | undefined;
  }): Promise<ExtendTrialResult> {
    if (!IsBillingEnabled) {
      throw new BadDataException(ProjectBillingRefusals.billingNotEnabled);
    }

    const project: Model | null = await this.findOneById({
      id: params.projectId,
      select: {
        _id: true,
        trialEndsAt: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        getProjectGoneMessage(params.projectId.toString()),
      );
    }

    if (!project.paymentProviderSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noSubscription);
    }

    if (!project.paymentProviderMeteredSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noUsageSubscription);
    }

    await BillingService.extendTrial({
      subscriptionId: project.paymentProviderSubscriptionId,
      meteredSubscriptionId: project.paymentProviderMeteredSubscriptionId,
      trialEndsAt: params.trialEndsAt,
    });

    let voidedInvoiceIds: Array<string> = [];
    let failedToVoidInvoices: Array<ExtendTrialFailedInvoice> = [];
    let voidOpenInvoicesError: string | undefined = undefined;

    /*
     * Only void open invoices AFTER the trial extension itself succeeded at
     * the payment provider: voiding cannot be undone, so a refused extension
     * must never waive owed invoices. A failure here is returned alongside
     * the extended trial rather than thrown, so the new trial date and
     * subscription statuses are still persisted below.
     */
    if (params.voidOpenInvoices && project.paymentProviderCustomerId) {
      try {
        const voidResult: VoidOpenInvoicesResult =
          await BillingInvoiceService.voidOpenInvoicesForProject({
            projectId: project.id!,
            paymentProviderCustomerId: project.paymentProviderCustomerId,
            voidedByUserId: params.extendedByUserId,
          });
        voidedInvoiceIds = voidResult.voidedInvoiceIds;
        failedToVoidInvoices = voidResult.failedToVoidInvoices;
      } catch (err) {
        logger.error(err, {
          projectId: project.id?.toString(),
        } as LogAttributes);
        voidOpenInvoicesError =
          err instanceof Error && err.message
            ? err.message
            : "Could not read the project's open invoices to void them.";
      }
    }

    /*
     * Pushing trial_end out puts the subscriptions back into `trialing`. Read
     * the statuses back rather than assuming them, so the project row - which
     * drives the customer's trial banner and the paywall - matches Stripe.
     */
    const subscriptionStatus: SubscriptionStatus =
      await BillingService.getSubscriptionStatus(
        project.paymentProviderSubscriptionId,
      );

    const meteredSubscriptionStatus: SubscriptionStatus =
      await BillingService.getSubscriptionStatus(
        project.paymentProviderMeteredSubscriptionId,
      );

    const updateData: QueryDeepPartialEntity<Model> = {
      trialEndsAt: params.trialEndsAt,
      paymentProviderSubscriptionStatus: subscriptionStatus,
      paymentProviderMeteredSubscriptionStatus: meteredSubscriptionStatus,
    };

    /*
     * A trial extended past its end serves the project again: its probe work
     * is made due now (#12697).
     */
    const servedBefore: Set<string> | null =
      await ProjectsServedAgain.readServedBefore([project.id!], updateData);

    await this.updateOneById({
      id: project.id!,
      data: updateData,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    await ProjectsServedAgain.resume({
      projectIds: [project.id!],
      servedBefore: servedBefore,
    });

    /*
     * The audit trail for handing out free service. There is no generic
     * admin-action table, so the acting master admin goes in the log line.
     */
    logger.info(
      `Trial for project ${project.id?.toString()} extended from ${
        project.trialEndsAt?.toISOString() || "none"
      } to ${params.trialEndsAt.toISOString()} by master admin ${
        params.extendedByUserId?.toString() || "unknown"
      }${
        params.voidOpenInvoices
          ? ` (voidOpenInvoices=true, voided=${voidedInvoiceIds.length}, failed=${failedToVoidInvoices.length})`
          : ""
      }`,
    );

    return {
      voidedInvoiceIds,
      failedToVoidInvoices,
      ...(voidOpenInvoicesError ? { voidOpenInvoicesError } : {}),
    };
  }

  /*
   * The first-subscription conversion.
   *
   * A project created directly on a paid plan never passes through changePlan,
   * so the plan-change pass below never sees it — and could not report it if
   * it did, because direction is decided by plan ORDER and a first plan has no
   * previous tier to compare against. That left the most bid-worthy self-serve
   * conversion there is emitting nothing at all: a visitor could click an ad,
   * sign up, pick Growth and pay, and no channel carried a single event.
   *
   * It is its own event rather than an upgrade with an empty old_plan because
   * this is new business and an upgrade is expansion. Mixing them is a
   * distinction nothing downstream could restore.
   *
   * Free projects reach here too — a project on the free plan is still
   * subscribed at the payment provider — so the paid check is what keeps this
   * a revenue event.
   */
  private captureSubscriptionStartedAnalytics(data: {
    project: Model;
    plan: SubscriptionPlan;
    planId: string;
    seats: number;
    trialEndsAt: Date | null;
  }): void {
    if (!data.project.createdOwnerEmail) {
      return;
    }

    // Per-month amount, or null when unknown (custom pricing / unknown plan).
    const monthlyAmountInUSD: number | null = data.plan.isCustomPricing()
      ? null
      : data.plan.getYearlyPlanId() === data.planId
        ? data.plan.getYearlySubscriptionAmountInUSD()
        : data.plan.getMonthlySubscriptionAmountInUSD();

    const planIsPaid: boolean =
      data.plan.isCustomPricing() ||
      (monthlyAmountInUSD !== null && monthlyAmountInUSD > 0);

    if (!planIsPaid) {
      return;
    }

    const properties: JSONObject = {
      project_id: data.project.id?.toString() || "",
      new_plan: data.plan.getName(),
      seats: data.seats,
      /*
       * Always true. The project went straight from not existing to paying,
       * which is the acquisition this event exists to report.
       */
      is_paid_conversion: true,
      has_custom_pricing: data.plan.isCustomPricing(),
      /*
       * A plan with a free trial starts it here, with no card: value is then
       * what the plan will cost, not money received, and a receiver has to be
       * able to tell the two apart.
       */
      is_trial: Boolean(data.trialEndsAt),
      ...(data.trialEndsAt
        ? { trial_ends_at: OneUptimeDate.toString(data.trialEndsAt) }
        : {}),
      ...utmAnalyticsProperties(data.project as unknown as JSONObject),
      click_ids: data.project.clickIds || {},
    };

    if (monthlyAmountInUSD !== null) {
      properties["new_monthly_amount_in_usd"] = monthlyAmountInUSD;
      // Value for ROAS reporting: monthly recurring revenue at the start.
      properties["value"] = monthlyAmountInUSD * data.seats;
      properties["currency"] = "USD";
    }

    /*
     * Captured before the deferred builder below closes over it: the narrowing
     * from the createdOwnerEmail guard above does not survive into a callback.
     */
    const ownerEmail: string = data.project.createdOwnerEmail.toString();

    ProductAnalytics.capture({
      event: "server/subscription_started",
      distinctId: ownerEmail,
      properties: properties,
    });

    MarketingEventUtil.emitInBackground(() => {
      return MarketingEventUtil.buildEvent({
        eventType: MarketingEventType.SubscriptionStarted,
        /*
         * Naturally unique: a project has exactly one first subscription, so a
         * queue retry carries the identical id and the receiver dedupes it.
         * Unlike a plan change, this needs no timestamp to separate it from
         * the next one — there is no next one.
         */
        eventId: `${MarketingEventType.SubscriptionStarted}:${data.project.id?.toString()}`,
        occurredAt: data.project.createdAt || new Date(),
        email: ownerEmail,
        attributionSource: data.project,
        data: properties,
      });
    });
  }

  /*
   * The paid-conversion event for ad platforms: fires server-side (immune to
   * ad blockers) whenever a project's subscription plan changes, with enough
   * detail (plan amounts, attribution) for revenue reporting and offline
   * conversion uploads.
   *
   * Upgrade/downgrade is classified by plan tier (getPlanOrder), not price:
   * monthly<->yearly switches of the same tier and custom-pricing plans
   * (amount sentinel -1) would misclassify on price comparison.
   */
  private capturePlanChangeAnalytics(data: {
    project: Model;
    newPlan: SubscriptionPlan;
    newPlanId: string;
    seats: number;
  }): void {
    if (!data.project.createdOwnerEmail) {
      return;
    }

    const oldPlanId: string | undefined =
      data.project.paymentProviderPlanId || undefined;

    // Re-submitting the currently active plan is a no-op, not a plan change.
    if (oldPlanId === data.newPlanId) {
      return;
    }

    const oldPlan: SubscriptionPlan | undefined = oldPlanId
      ? SubscriptionPlan.getSubscriptionPlanById(oldPlanId, getAllEnvVars())
      : undefined;

    // Per-month amount, or null when unknown (custom pricing / unknown plan).
    const getMonthlyAmountInUSD: (
      plan: SubscriptionPlan | undefined,
      planId: string | undefined,
    ) => number | null = (
      plan: SubscriptionPlan | undefined,
      planId: string | undefined,
    ): number | null => {
      if (!plan || !planId || plan.isCustomPricing()) {
        return null;
      }
      return plan.getYearlyPlanId() === planId
        ? plan.getYearlySubscriptionAmountInUSD()
        : plan.getMonthlySubscriptionAmountInUSD();
    };

    const oldMonthlyAmountInUSD: number | null = getMonthlyAmountInUSD(
      oldPlan,
      oldPlanId,
    );
    const newMonthlyAmountInUSD: number | null = getMonthlyAmountInUSD(
      data.newPlan,
      data.newPlanId,
    );

    const oldPlanOrder: number | null = oldPlan ? oldPlan.getPlanOrder() : null;
    const newPlanOrder: number = data.newPlan.getPlanOrder();

    const newPlanIsPaid: boolean =
      data.newPlan.isCustomPricing() ||
      (newMonthlyAmountInUSD !== null && newMonthlyAmountInUSD > 0);

    const properties: JSONObject = {
      project_id: data.project.id?.toString() || "",
      old_plan: oldPlan?.getName() || "",
      new_plan: data.newPlan.getName(),
      seats: data.seats,
      is_upgrade: oldPlanOrder !== null && newPlanOrder > oldPlanOrder,
      is_downgrade: oldPlanOrder !== null && newPlanOrder < oldPlanOrder,
      // Same tier, different plan id: monthly<->yearly billing switch.
      is_interval_change:
        oldPlanOrder !== null && newPlanOrder === oldPlanOrder,
      is_paid_conversion: oldMonthlyAmountInUSD === 0 && newPlanIsPaid,
      has_custom_pricing: data.newPlan.isCustomPricing(),
      ...utmAnalyticsProperties(data.project as unknown as JSONObject),
      click_ids: data.project.clickIds || {},
    };

    if (oldMonthlyAmountInUSD !== null) {
      properties["old_monthly_amount_in_usd"] = oldMonthlyAmountInUSD;
    }

    if (newMonthlyAmountInUSD !== null) {
      properties["new_monthly_amount_in_usd"] = newMonthlyAmountInUSD;
      // Value for ROAS reporting: monthly recurring revenue after the change.
      properties["value"] = newMonthlyAmountInUSD * data.seats;
      properties["currency"] = "USD";
    }

    ProductAnalytics.capture({
      event: "server/subscription_plan_changed",
      distinctId: data.project.createdOwnerEmail.toString(),
      properties: properties,
    });

    this.emitPlanChangeMarketingEvent({
      project: data.project,
      properties: properties,
      isUpgrade: properties["is_upgrade"] === true,
      isDowngrade: properties["is_downgrade"] === true,
    });
  }

  /*
   * The outbound subscription_upgraded / subscription_downgraded conversions.
   *
   * Rides on the analytics pass above rather than on the plan-change path
   * directly, because that is where "is this an upgrade" is already decided —
   * by plan ORDER, not price, so a monthly-to-yearly switch at the same tier
   * is neither. Duplicating that comparison here is how the two would
   * eventually disagree about what a customer did.
   *
   * Only real tier movements are emitted. A first plan on a project with no
   * previous one has no direction (both flags read false, since oldPlanOrder
   * is null), and an interval change is not a conversion — sending either as
   * an upgrade would inflate exactly the number this exists to report.
   */
  private emitPlanChangeMarketingEvent(data: {
    project: Model;
    properties: JSONObject;
    isUpgrade: boolean;
    isDowngrade: boolean;
  }): void {
    if (!data.isUpgrade && !data.isDowngrade) {
      return;
    }

    const eventType: MarketingEventType = data.isUpgrade
      ? MarketingEventType.SubscriptionUpgraded
      : MarketingEventType.SubscriptionDowngraded;

    const occurredAt: Date = new Date();

    MarketingEventUtil.emitInBackground(() => {
      return MarketingEventUtil.buildEvent({
        eventType: eventType,
        /*
         * A project can legitimately upgrade, downgrade and upgrade again, so
         * unlike a signup or a booking there is no naturally unique key —
         * the instant is what separates one change from the next.
         */
        eventId: `${eventType}:${data.project.id?.toString()}:${occurredAt.toISOString()}`,
        occurredAt: occurredAt,
        email: data.project.createdOwnerEmail?.toString(),
        attributionSource: data.project,
        data: data.properties,
      });
    });
  }

  /*
   * Tells the operator's Slack channel (NOTIFICATION_SLACK_WEBHOOK_ON
   * _SUBSCRIPTION_UPDATE) that a project's plan changed, or its
   * subscription was reactivated, with the plan it is on now
   * (OperatorSlackNotice). The project is read again for it; the message is
   * posted in the background, so the plan change waits on no webhook.
   */
  private async sendSubscriptionChangeWebhookSlackNotification(
    projectId: ObjectID,
  ): Promise<void> {
    if (!NotificationSlackWebhookOnSubscriptionUpdate) {
      return;
    }

    // fetch project again.
    const project: Model | null = await this.findOneById({
      id: new ObjectID(projectId.toString()),
      select: {
        name: true,
        _id: true,
        createdOwnerName: true,
        createdOwnerEmail: true,
        planName: true,
        createdByUserId: true,
        paymentProviderSubscriptionStatus: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    void OperatorSlackNotice.post({
      webhookUrl: NotificationSlackWebhookOnSubscriptionUpdate,
      text: OperatorSlackNotice.getProjectPlanChangedText({
        project: project,
        isBillingEnabled: IsBillingEnabled,
      }),
      about: "plan change",
      projectId: projectId,
    });
  }

  /**
   * Names of every row of `service` already scoped to `projectId`.
   *
   * The addDefault* seeders below each create a fixed set of named rows on a
   * column that is unique per project (@UniqueColumnBy("projectId") on `name`).
   * The SAME defaults are created in two places: here, in the project-create
   * hooks, AND by backfill data migrations (e.g.
   * AddDefaultAlertSeverityAndStateToExistingProjects). Creating a name that
   * already exists throws "<X> with the same name already exists" in
   * DatabaseService.checkUniqueColumnBy — and because the DataMigration runner
   * halts the whole chain at the first failure, that single throw freezes every
   * later migration. Each seeder guards its creates against this set so both
   * paths are idempotent / safe to re-run.
   */
  private async getExistingProjectScopedNames<TBaseModel extends BaseModel>(
    service: DatabaseService<TBaseModel>,
    projectId: ObjectID,
  ): Promise<Set<string | undefined>> {
    const items: Array<TBaseModel> = await service.findBy({
      query: {
        projectId: projectId,
      } as Query<TBaseModel>,
      select: {
        name: true,
      } as Select<TBaseModel>,
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    return new Set(
      items.map((item: TBaseModel): string | undefined => {
        return (item as { name?: string | undefined }).name;
      }),
    );
  }

  private async addDefaultScheduledMaintenanceState(
    createdItem: Model,
  ): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(
        ScheduledMaintenanceStateService,
        projectId,
      );

    if (!existingNames.has("Scheduled")) {
      const createdScheduledMaintenanceState: ScheduledMaintenanceState =
        new ScheduledMaintenanceState();
      createdScheduledMaintenanceState.name = "Scheduled";
      createdScheduledMaintenanceState.description =
        "When an event is scheduled, it belongs to this state";
      createdScheduledMaintenanceState.color = Black;
      createdScheduledMaintenanceState.isScheduledState = true;
      createdScheduledMaintenanceState.projectId = projectId;
      createdScheduledMaintenanceState.order = 1;

      await ScheduledMaintenanceStateService.create({
        data: createdScheduledMaintenanceState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Ongoing")) {
      const ongoingScheduledMaintenanceState: ScheduledMaintenanceState =
        new ScheduledMaintenanceState();
      ongoingScheduledMaintenanceState.name = "Ongoing";
      ongoingScheduledMaintenanceState.description =
        "When an event is ongoing, it belongs to this state.";
      ongoingScheduledMaintenanceState.color = Yellow;
      ongoingScheduledMaintenanceState.isOngoingState = true;
      ongoingScheduledMaintenanceState.projectId = projectId;
      ongoingScheduledMaintenanceState.order = 2;

      await ScheduledMaintenanceStateService.create({
        data: ongoingScheduledMaintenanceState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Ended")) {
      const endedScheduledMaintenanceState: ScheduledMaintenanceState =
        new ScheduledMaintenanceState();
      endedScheduledMaintenanceState.name = "Ended";
      endedScheduledMaintenanceState.description =
        "Maintenance events switch to this state when they end.";
      endedScheduledMaintenanceState.color = new Color("#4A4A4A");
      endedScheduledMaintenanceState.isEndedState = true;
      endedScheduledMaintenanceState.projectId = projectId;
      endedScheduledMaintenanceState.order = 3;

      await ScheduledMaintenanceStateService.create({
        data: endedScheduledMaintenanceState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Completed")) {
      const completedScheduledMaintenanceState: ScheduledMaintenanceState =
        new ScheduledMaintenanceState();
      completedScheduledMaintenanceState.name = "Completed";
      completedScheduledMaintenanceState.description =
        "When an event is completed, it belongs to this state.";
      completedScheduledMaintenanceState.color = Green;
      completedScheduledMaintenanceState.isResolvedState = true;
      completedScheduledMaintenanceState.projectId = projectId;
      completedScheduledMaintenanceState.order = 4;

      await ScheduledMaintenanceStateService.create({
        data: completedScheduledMaintenanceState,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    // Written: the lock its sign-in check held is given back before anything else.
    await SsoRequirementChanges.afterProjectCreate(onCreate);

    /*
     * Create billing. A project created for a marketplace purchase is billed
     * by the marketplace (MarketplaceSubscriptionService), so it gets no card
     * customer and no card subscriptions.
     */

    if (IsBillingEnabled && !createdItem.billingMarketplace) {
      const customerId: string = await BillingService.createCustomer({
        name: createdItem.name!,
        email: createdItem.createdOwnerEmail!,
        id: createdItem.id!,
      });

      /*
       * Written down before subscribing. subscribeToPlan reports metered
       * usage for this project while it runs, and that path looks the
       * project's billing customer up from this row: a paid-plan project with
       * no customer on record is refused with 402, which failed every
       * paid-plan signup. It also keeps the Stripe customer findable if the
       * subscription step fails.
       */
      await this.updateOneById({
        id: createdItem.id!,
        data: {
          paymentProviderCustomerId: customerId,
        },
        props: {
          isRoot: true,
        },
      });

      const plan: SubscriptionPlan | undefined =
        SubscriptionPlan.getSubscriptionPlanById(
          createdItem.paymentProviderPlanId!,
          getAllEnvVars(),
        );

      if (!plan) {
        throw new BadDataException("Invalid plan.");
      }
      // add subscription to this customer.

      const { subscriptionId, meteredSubscriptionId, trialEndsAt } =
        await BillingService.subscribeToPlan({
          projectId: createdItem.id!,
          customerId,
          serverMeteredPlans: MeteredPlanUtil.getAllMeteredPlans(),
          plan,
          quantity: 1,
          isYearly:
            plan.getYearlyPlanId() === createdItem.paymentProviderPlanId!,
          trial: true,
          promoCode: createdItem.paymentProviderPromoCode,
        });

      await this.updateOneById({
        id: createdItem.id!,
        data: {
          paymentProviderCustomerId: customerId,
          paymentProviderSubscriptionId: subscriptionId,
          paymentProviderMeteredSubscriptionId: meteredSubscriptionId,
          paymentProviderSubscriptionSeats: 1,
          trialEndsAt: (trialEndsAt || null) as any,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * Raised after the row is written, mirroring changePlan: the write is
       * what makes the subscription real to OneUptime, and the conversion
       * describes a subscription that exists.
       */
      this.captureSubscriptionStartedAnalytics({
        project: createdItem,
        plan: plan,
        planId: createdItem.paymentProviderPlanId!,
        seats: 1,
        trialEndsAt: trialEndsAt || null,
      });

      // mark the promo code as used it it exists.

      if (createdItem.paymentProviderPromoCode) {
        await PromoCodeService.updateOneBy({
          query: {
            promoCodeId: createdItem.paymentProviderPromoCode,
          },
          data: {
            isPromoCodeUsed: true,
            promoCodeUsedAt: OneUptimeDate.getCurrentDate(),
            projectId: createdItem.id!,
          },
          props: {
            isRoot: true,
          },
        });
      }
    }

    /*
     * Each addDefault* method only reads `createdItem.id` and writes rows to a
     * distinct table; none of them mutate `createdItem`. Running them in
     * parallel cuts the onCreate hook latency from sum-of-9 sequential DB
     * round-trips to max-of-9, which removes ~hundreds of ms on project
     * create.
     */
    await Promise.all([
      this.addDefaultIncidentSeverity(createdItem),
      this.addDefaultAlertSeverity(createdItem),
      this.addDefaultProjectTeams(createdItem),
      this.addDefaultMonitorStatus(createdItem),
      this.addDefaultIncidentState(createdItem),
      this.addDefaultIncidentPostmortemStatuses(createdItem),
      this.addDefaultScheduledMaintenanceState(createdItem),
      this.addDefaultAlertState(createdItem),
      this.addDefaultIncidentRoles(createdItem),
      this.addDefaultNetworkSiteTypes(createdItem),
      this.addDefaultNetworkDeviceRoles(createdItem),
      this.addDefaultSecurityCasePriorities(createdItem),
      this.addDefaultSecurityCaseStatuses(createdItem),
      this.addDefaultSecuritySources(createdItem),
    ]);

    // How long it keeps resolved incidents and alerts: the server's default.
    await this.applyServerRetentionDefaults(createdItem.id!);

    if (createdItem.createdOwnerEmail) {
      ProductAnalytics.capture({
        event: "server/project_created",
        distinctId: createdItem.createdOwnerEmail.toString(),
        /*
         * No project name: no event carries a name (issue #6830,
         * Docs/analytics/activation.md). The id joins it to the project.
         */
        properties: {
          project_id: createdItem.id?.toString() || "",
          plan: createdItem.planName?.toString() || "",
          ...utmAnalyticsProperties(createdItem as unknown as JSONObject),
          click_ids: createdItem.clickIds || {},
        },
      });
    }

    await this.sendProjectCreatedSlackNotification(createdItem.id!);

    return createdItem;
  }

  /*
   * A new project's retention of resolved incidents and alerts (issue
   * #6941): the server's default for each, set on Admin Dashboard >
   * Settings > Data Retention - Never, as every project before, when the
   * server has none. Written as OneUptime once the project exists: nobody
   * gives a new project these columns (they take no value on create), and
   * its owners change them afterwards like any other project's. Best-effort:
   * a project the write misses keeps everything, the safe way to be wrong.
   */
  public async applyServerRetentionDefaults(
    projectId: ObjectID,
  ): Promise<void> {
    const data: {
      incidentRetentionInDays?: number;
      alertRetentionInDays?: number;
      defaultTelemetryRetentionInDays?: number;
    } = {};

    try {
      const incident: ResolvedRecordRetentionServerLimits =
        await ResolvedRecordRetention.getServerLimits(
          ResolvedRecordKind.Incident,
        );
      const alert: ResolvedRecordRetentionServerLimits =
        await ResolvedRecordRetention.getServerLimits(ResolvedRecordKind.Alert);

      if (incident.defaultInDays !== KEEP_EVERY_RESOLVED_RECORD) {
        data.incidentRetentionInDays = incident.defaultInDays;
      }

      if (alert.defaultInDays !== KEEP_EVERY_RESOLVED_RECORD) {
        data.alertRetentionInDays = alert.defaultInDays;
      }
    } catch (err) {
      logger.error(
        `Project ${projectId.toString()} was created without the server's default retention of resolved incidents and alerts, so it keeps every one until its owners pick a length: ${String(err)}`,
      );
    }

    try {
      const telemetryDefaultInDays: number =
        await TelemetryRetentionLimits.getNewProjectDefaultRetentionInDays();

      if (
        telemetryDefaultInDays !== HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS
      ) {
        data.defaultTelemetryRetentionInDays = telemetryDefaultInDays;
      }
    } catch (err) {
      logger.error(
        `Project ${projectId.toString()} was created without the server's default telemetry retention, so it starts at ${HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS} days: ${String(err)}`,
      );
    }

    if (Object.keys(data).length === 0) {
      return;
    }

    try {
      await this.updateOneById({
        id: projectId,
        data: data,
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(
        `Project ${projectId.toString()} failed to save the server's default retention settings: ${String(err)}`,
      );
    }
  }

  /*
   * Tells the operator's Slack channel (NOTIFICATION_SLACK_WEBHOOK_ON_CREATED
   * _PROJECT) that a project was created, by whom and on which plan
   * (OperatorSlackNotice). The project is read again for it; the message is
   * posted in the background, so the create waits on no webhook.
   *
   * Every project is announced. The message used to go only when its creator
   * had both a name and an email, so a project created by a user with no
   * name - one made by an invitation or by SSO - never reached the channel;
   * a creator is now named by whichever of the two is known.
   */
  private async sendProjectCreatedSlackNotification(
    projectId: ObjectID,
  ): Promise<void> {
    if (!NotificationSlackWebhookOnCreateProject) {
      return;
    }

    // fetch project again.
    const project: Model | null = await this.findOneById({
      id: projectId,
      select: {
        name: true,
        _id: true,
        createdOwnerName: true,
        createdOwnerEmail: true,
        planName: true,
        createdByUserId: true,
        paymentProviderSubscriptionStatus: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    void OperatorSlackNotice.post({
      webhookUrl: NotificationSlackWebhookOnCreateProject,
      text: OperatorSlackNotice.getProjectCreatedText({
        project: project,
        isBillingEnabled: IsBillingEnabled,
      }),
      about: "project creation",
      projectId: projectId,
    });
  }

  private async addDefaultIncidentState(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(IncidentStateService, projectId);

    if (!existingNames.has("Identified")) {
      const createdIncidentState: IncidentState = new IncidentState();
      createdIncidentState.name = "Identified";
      createdIncidentState.description =
        "When an incident is created, it belongs to this state";
      createdIncidentState.color = Red;
      createdIncidentState.isCreatedState = true;
      createdIncidentState.projectId = projectId;
      createdIncidentState.order = 1;

      await IncidentStateService.create({
        data: createdIncidentState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Acknowledged")) {
      const acknowledgedIncidentState: IncidentState = new IncidentState();
      acknowledgedIncidentState.name = "Acknowledged";
      acknowledgedIncidentState.description =
        "When an incident is acknowledged, it belongs to this state.";
      acknowledgedIncidentState.color = Yellow;
      acknowledgedIncidentState.isAcknowledgedState = true;
      acknowledgedIncidentState.projectId = projectId;
      acknowledgedIncidentState.order = 2;

      await IncidentStateService.create({
        data: acknowledgedIncidentState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Resolved")) {
      const resolvedIncidentState: IncidentState = new IncidentState();
      resolvedIncidentState.name = "Resolved";
      resolvedIncidentState.description =
        "When an incident is resolved, it belongs to this state.";
      resolvedIncidentState.color = Green;
      resolvedIncidentState.isResolvedState = true;
      resolvedIncidentState.projectId = projectId;
      resolvedIncidentState.order = 3;

      await IncidentStateService.create({
        data: resolvedIncidentState,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  /*
   * The project's postmortem statuses (Common/Utils/Incident/PostmortemStatus):
   * Not Started, Draft and Completed, which OneUptime moves postmortems into
   * by itself, and Not Needed, after Completed so it counts as done. Made one
   * after another, top first, so each takes its place. Idempotent: a status
   * whose name the project has is not made again, nor a built-in one the
   * project has under another name - the backfill for projects from before
   * statuses (AddDefaultPostmortemStatusesToExistingProjects) runs this too.
   */
  @CaptureSpan()
  public async addDefaultIncidentPostmortemStatuses(
    createdItem: Model,
  ): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    const existing: Array<IncidentPostmortemStatus> =
      await IncidentPostmortemStatusService.findBy({
        query: {
          projectId: projectId,
        },
        select: {
          name: true,
          isNotStartedStatus: true,
          isDraftStatus: true,
          isCompletedStatus: true,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    const existingNames: Set<string> = new Set(
      existing.map((status: IncidentPostmortemStatus): string => {
        return status.name || "";
      }),
    );

    const existingFlags: Set<string> = new Set();

    for (const status of existing) {
      for (const flag of [
        "isNotStartedStatus",
        "isDraftStatus",
        "isCompletedStatus",
      ]) {
        if ((status as unknown as Record<string, unknown>)[flag] === true) {
          existingFlags.add(flag);
        }
      }
    }

    for (const defaultStatus of DEFAULT_POSTMORTEM_STATUSES) {
      if (existingNames.has(defaultStatus.name)) {
        continue;
      }

      if (defaultStatus.flag && existingFlags.has(defaultStatus.flag)) {
        continue;
      }

      await IncidentPostmortemStatusService.create({
        data: this.buildDefaultPostmortemStatus(projectId, defaultStatus),
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  /*
   * The project's security case priorities and statuses (Security Events >
   * Settings): the five priorities and four statuses every case had before
   * they became the project's own, each the built-in one of its detection
   * severity or stage (SecurityCaseDefaultValues). Idempotent.
   */
  @CaptureSpan()
  public async addDefaultSecurityCasePriorities(
    createdItem: Model,
  ): Promise<Model> {
    await SecurityCaseDefaultValues.addDefaultPriorities(createdItem.id!);

    return createdItem;
  }

  @CaptureSpan()
  public async addDefaultSecurityCaseStatuses(
    createdItem: Model,
  ): Promise<Model> {
    await SecurityCaseDefaultValues.addDefaultStatuses(createdItem.id!);

    return createdItem;
  }

  /*
   * Built-in read-only security sources ("Your logs" and "Your OneUptime
   * data") start on for every new project whose plan includes telemetry
   * features, so attacks in logs, traces, network flows, session replays,
   * cloud audit logs (and the audit log on Enterprise) show up without a
   * manual flip of every switch. Idempotent.
   */
  @CaptureSpan()
  public async addDefaultSecuritySources(createdItem: Model): Promise<Model> {
    if (createdItem.reseller?.enableTelemetryFeatures === false) {
      return createdItem;
    }

    if (
      createdItem.resellerId &&
      createdItem.reseller?.enableTelemetryFeatures !== true
    ) {
      const reseller: Reseller | null = await ResellerService.findOneById({
        id: createdItem.resellerId,
        select: {
          _id: true,
          enableTelemetryFeatures: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!reseller?.enableTelemetryFeatures) {
        return createdItem;
      }
    }

    await SecuritySourceDefaultValues.addDefaultSecuritySources(
      createdItem.id!,
    );

    return createdItem;
  }

  private buildDefaultPostmortemStatus(
    projectId: ObjectID,
    defaultStatus: DefaultPostmortemStatus,
  ): IncidentPostmortemStatus {
    const status: IncidentPostmortemStatus = new IncidentPostmortemStatus();
    status.projectId = projectId;
    status.name = defaultStatus.name;
    status.description = defaultStatus.description;
    status.color = defaultStatus.color;
    status.order = defaultStatus.order;
    status.isNotStartedStatus = defaultStatus.flag === "isNotStartedStatus";
    status.isDraftStatus = defaultStatus.flag === "isDraftStatus";
    status.isCompletedStatus = defaultStatus.flag === "isCompletedStatus";

    return status;
  }

  @CaptureSpan()
  public async addDefaultAlertState(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(AlertStateService, projectId);

    if (!existingNames.has("Identified")) {
      const createdAlertState: AlertState = new AlertState();
      createdAlertState.name = "Identified";
      createdAlertState.description =
        "When an alert is created, it belongs to this state";
      createdAlertState.color = Red;
      createdAlertState.isCreatedState = true;
      createdAlertState.projectId = projectId;
      createdAlertState.order = 1;

      await AlertStateService.create({
        data: createdAlertState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Acknowledged")) {
      const acknowledgedAlertState: AlertState = new AlertState();
      acknowledgedAlertState.name = "Acknowledged";
      acknowledgedAlertState.description =
        "When an alert is acknowledged, it belongs to this state.";
      acknowledgedAlertState.color = Yellow;
      acknowledgedAlertState.isAcknowledgedState = true;
      acknowledgedAlertState.projectId = projectId;
      acknowledgedAlertState.order = 2;

      await AlertStateService.create({
        data: acknowledgedAlertState,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Resolved")) {
      const resolvedAlertState: AlertState = new AlertState();
      resolvedAlertState.name = "Resolved";
      resolvedAlertState.description =
        "When an alert is resolved, it belongs to this state.";
      resolvedAlertState.color = Green;
      resolvedAlertState.isResolvedState = true;
      resolvedAlertState.projectId = projectId;
      resolvedAlertState.order = 3;

      await AlertStateService.create({
        data: resolvedAlertState,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  /*
   * NOTE ON THE TWO-TIER SCALE, and what it costs downstream.
   *
   * This seeds TWO alert severities (High 1 / Low 2) while
   * `addDefaultIncidentSeverity` immediately below seeds THREE
   * (Critical Incident 1 / Major Incident 2 / Minor Incident 3). That
   * asymmetry is load-bearing for monitor recommendations:
   * `MonitorRecommendationSeverityMapper` maps a recommendation's declared
   * `Critical` onto rank 1 and `Warning` onto rank 2, so on a default project
   * a Warning template opens a "Major Incident" but an alert whose severity
   * reads "Low" — which is how an alert email can say SEVERITY: Low for a
   * catalog card badged Warning.
   *
   * If a third alert tier is ever added here to close that gap, it CANNOT
   * ship alone. This function only seeds names a project does not already
   * have, so existing projects would keep the two-tier scale and map Warning
   * differently from new ones indefinitely. It needs a paired data migration
   * over every existing project — see
   * App/FeatureSet/Workers/DataMigrations/AddDefaultAlertSeverityAndStateToExistingProjects.ts
   * for the shape — and that migration has to decide what to do about the
   * `order` of a "Low" row a project may have reordered or renamed itself.
   */
  @CaptureSpan()
  public async addDefaultAlertSeverity(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(AlertSeverityService, projectId);

    if (!existingNames.has("High")) {
      const highSeverity: AlertSeverity = new AlertSeverity();
      highSeverity.name = "High";
      highSeverity.description =
        "Issues causing very high impact to customers. Immediate attention is required.";
      highSeverity.color = Moroon500;
      highSeverity.projectId = projectId;
      highSeverity.order = 1;

      await AlertSeverityService.create({
        data: highSeverity,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Low")) {
      const lowSeverity: AlertSeverity = new AlertSeverity();
      lowSeverity.name = "Low";
      lowSeverity.description = "Issues causing low impact to customers.";
      lowSeverity.color = Yellow500;
      lowSeverity.projectId = projectId;
      lowSeverity.order = 2;

      await AlertSeverityService.create({
        data: lowSeverity,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  private async addDefaultIncidentSeverity(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(
        IncidentSeverityService,
        projectId,
      );

    if (!existingNames.has("Critical Incident")) {
      const criticalIncident: IncidentSeverity = new IncidentSeverity();
      criticalIncident.name = "Critical Incident";
      criticalIncident.description =
        "Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.";
      criticalIncident.color = Moroon500;
      criticalIncident.projectId = projectId;
      criticalIncident.order = 1;

      await IncidentSeverityService.create({
        data: criticalIncident,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Major Incident")) {
      const majorIncident: IncidentSeverity = new IncidentSeverity();
      majorIncident.name = "Major Incident";
      majorIncident.description =
        "Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing.";
      majorIncident.color = Red;
      majorIncident.projectId = projectId;
      majorIncident.order = 2;

      await IncidentSeverityService.create({
        data: majorIncident,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Minor Incident")) {
      const minorIncident: IncidentSeverity = new IncidentSeverity();
      minorIncident.name = "Minor Incident";
      minorIncident.description =
        "Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance.";
      minorIncident.color = Yellow;
      minorIncident.projectId = projectId;
      minorIncident.order = 3;

      await IncidentSeverityService.create({
        data: minorIncident,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  /*
   * A new project starts with one incident role: Incident Commander, the
   * person in charge of the response. It is the primary role: declaring an
   * incident from the dashboard puts the declarer in it when nobody else was
   * picked, and an incident still without one gets the first person to
   * change its state (IncidentStateTimelineService). So it is the one role
   * that cannot be deleted, and it is always held by one person
   * (IncidentRoleService refuses both).
   *
   * Projects used to start with Responder, Communications Lead and Observer
   * too. The maintainer: "To make things simple, can we remove all the roles
   * except Incident Commander by default? People can add more roles if they
   * feel like." Projects that already have those roles keep them: nothing
   * here, or anywhere else, removes a role.
   *
   * Public because the AddDefaultIncidentRolesToExistingProjects data
   * migration seeds projects that have no roles at all through it.
   */
  public async addDefaultIncidentRoles(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(IncidentRoleService, projectId);

    if (!existingNames.has("Incident Commander")) {
      const incidentCommander: IncidentRole = new IncidentRole();
      incidentCommander.name = "Incident Commander";
      incidentCommander.description =
        "Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.";
      incidentCommander.color = Purple500;
      incidentCommander.roleIcon = IconProp.ShieldCheck;
      incidentCommander.projectId = projectId;
      incidentCommander.isPrimaryRole = true;
      incidentCommander.isDeleteable = false;

      await IncidentRoleService.create({
        data: incidentCommander,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  private async addDefaultMonitorStatus(createdItem: Model): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent — see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(MonitorStatusService, projectId);

    if (!existingNames.has("Operational")) {
      const operationalStatus: MonitorStatus = new MonitorStatus();
      operationalStatus.name = "Operational";
      operationalStatus.description = "Monitor operating normally";
      operationalStatus.projectId = projectId;
      operationalStatus.priority = 1;
      operationalStatus.isOperationalState = true;
      operationalStatus.color = Green;

      await MonitorStatusService.create({
        data: operationalStatus,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Degraded")) {
      const degradedStatus: MonitorStatus = new MonitorStatus();
      degradedStatus.name = "Degraded";
      degradedStatus.description =
        "Monitor is operating at reduced performance.";
      degradedStatus.priority = 2;
      degradedStatus.projectId = projectId;
      degradedStatus.color = Yellow;

      await MonitorStatusService.create({
        data: degradedStatus,
        props: {
          isRoot: true,
        },
      });
    }

    if (!existingNames.has("Offline")) {
      const downStatus: MonitorStatus = new MonitorStatus();
      downStatus.name = "Offline";
      downStatus.description = "Monitor is offline.";
      downStatus.isOfflineState = true;
      downStatus.projectId = projectId;
      downStatus.priority = 3;
      downStatus.color = Red;

      await MonitorStatusService.create({
        data: downStatus,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  /**
   * Seeds the per-project network site type lookup table.
   *
   * Site types used to be a hardcoded enum. They are now a configurable
   * per-project lookup table so a project can rename "Unit" to "Store" or add
   * hierarchy levels of its own — which means every project needs its own
   * seeded copy of the defaults.
   *
   * Public (unlike the sibling seeders above) because the
   * BackfillNetworkSiteTypes data migration calls it to seed types into
   * projects that existed before the table did — same precedent as
   * addDefaultAlertSeverity / addDefaultAlertState.
   */
  @CaptureSpan()
  public async addDefaultNetworkSiteTypes(
    createdItem: Model,
    options?: { setParentRelationships?: boolean },
  ): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    const existingNetworkSiteTypes: Array<NetworkSiteType> = [];
    let networkSiteTypeSkip: number = 0;

    while (true) {
      const page: Array<NetworkSiteType> = await NetworkSiteTypeService.findBy({
        query: { projectId },
        select: { _id: true, name: true },
        sort: { _id: SortOrder.Ascending },
        limit: LIMIT_MAX,
        skip: networkSiteTypeSkip,
        props: { isRoot: true },
      });

      existingNetworkSiteTypes.push(...page);

      if (page.length < LIMIT_MAX) {
        break;
      }

      networkSiteTypeSkip += page.length;
    }

    const networkSiteTypeByName: Map<string, NetworkSiteType> = new Map<
      string,
      NetworkSiteType
    >();

    for (const networkSiteType of existingNetworkSiteTypes) {
      if (networkSiteType.name) {
        networkSiteTypeByName.set(networkSiteType.name, networkSiteType);
      }
    }

    /*
     * DefaultNetworkSiteTypeCreationOrder lists parents before children, so a
     * parent's ID is always available by the time its child is created. The
     * parent mapping itself is shared with the data migration that repairs
     * projects created before type parents existed.
     *
     * isUnitLevel is true for "Unit" only. It is load-bearing, not a label:
     * the network map drills sites of a unit-level type into their device
     * topology instead of a child-site map, and the health rollup counts them
     * as units. Downstream code keys off this flag rather than the name,
     * because the name is user-editable once seeded.
     */
    const defaultNetworkSiteTypes: Readonly<
      Record<
        DefaultNetworkSiteType,
        {
          description: string;
          isUnitLevel: boolean;
        }
      >
    > = {
      [DefaultNetworkSiteType.AccountType]: {
        description:
          "Top level grouping - the kind of account the sites underneath it belong to.",
        isUnitLevel: false,
      },
      [DefaultNetworkSiteType.Region]: {
        description:
          "A broad geographic region that groups markets and the sites within them.",
        isUnitLevel: false,
      },
      [DefaultNetworkSiteType.Franchisee]: {
        description:
          "An operator or franchise partner responsible for a group of sites.",
        isUnitLevel: false,
      },
      [DefaultNetworkSiteType.Market]: {
        description: "A metro or trade area that groups the sites within it.",
        isUnitLevel: false,
      },
      [DefaultNetworkSiteType.Unit]: {
        description:
          "An individual location with network devices. This is the leaf level of the hierarchy.",
        isUnitLevel: true,
      },
      [DefaultNetworkSiteType.DataCenter]: {
        description:
          "A data center or core facility that hosts shared infrastructure.",
        isUnitLevel: false,
      },
      [DefaultNetworkSiteType.Other]: {
        description: "Any site that does not fit the other levels.",
        isUnitLevel: false,
      },
    };

    /*
     * `order` is a sibling display order, not a proxy for depth. Increment a
     * separate counter per parent: the default chain's only child is 1 at each
     * level, while the three roots are Account Type (1), Data Center (2), and
     * Other (3).
     */
    const nextOrderByParent: Map<DefaultNetworkSiteType | null, number> =
      new Map<DefaultNetworkSiteType | null, number>();

    for (const name of DefaultNetworkSiteTypeCreationOrder) {
      const defaultNetworkSiteType: {
        description: string;
        isUnitLevel: boolean;
      } = defaultNetworkSiteTypes[name];
      const parentName: DefaultNetworkSiteType | null =
        options?.setParentRelationships === false
          ? null
          : DefaultNetworkSiteTypeParent[name];
      const siblingOrder: number = (nextOrderByParent.get(parentName) || 0) + 1;
      nextOrderByParent.set(parentName, siblingOrder);

      if (networkSiteTypeByName.has(name)) {
        continue;
      }

      const networkSiteType: NetworkSiteType = new NetworkSiteType();
      networkSiteType.name = name;
      networkSiteType.description = defaultNetworkSiteType.description;
      networkSiteType.isUnitLevel = defaultNetworkSiteType.isUnitLevel;
      networkSiteType.projectId = projectId;
      networkSiteType.order = siblingOrder;

      if (parentName) {
        const parent: NetworkSiteType | undefined =
          networkSiteTypeByName.get(parentName);

        if (!parent?.id) {
          throw new BadDataException(
            `Cannot create the default ${name} Network Site Type because its ${parentName} parent could not be resolved.`,
          );
        }

        networkSiteType.parentNetworkSiteTypeId = parent.id;
      }

      const createdNetworkSiteType: NetworkSiteType =
        await NetworkSiteTypeService.create({
          data: networkSiteType,
          props: {
            isRoot: true,
          },
        });

      networkSiteTypeByName.set(name, createdNetworkSiteType);
    }

    return createdItem;
  }

  /**
   * Seeds the per-project network device role lookup table.
   *
   * Device roles used to be a fixed union with the label, the silhouette and
   * the "is this a core device?" flag hardcoded in three different modules.
   * They are now a configurable per-project table, so a project can rename
   * "Wireless AP" to "Access Point", draw firewalls as something else, or add
   * a role of its own - which means every project needs its own seeded copy of
   * the defaults.
   *
   * Public for the same reason addDefaultNetworkSiteTypes is: the
   * BackfillNetworkDeviceRoles data migration calls it to seed roles into
   * projects that existed before the table did, so the defaults are defined
   * once and cannot drift between project creation and the backfill.
   *
   * The key is passed explicitly rather than derived from the name. It has to
   * be exactly what the SNMP classifier emits - "wirelessAccessPoint", which
   * no derivation from "Wireless AP" would produce - or a classified access
   * point would match no row.
   */
  @CaptureSpan()
  public async addDefaultNetworkDeviceRoles(
    createdItem: Model,
  ): Promise<Model> {
    const projectId: ObjectID = createdItem.id!;

    // Idempotent - see getExistingProjectScopedNames.
    const existingNames: Set<string | undefined> =
      await this.getExistingProjectScopedNames(
        NetworkDeviceRoleService,
        projectId,
      );

    /*
     * Also guarded on the key, not just the name: a project that renamed the
     * seeded "Router" to "Edge Router" must not get a second row called
     * "Router" the next time this runs, and the key is the identity that
     * survives the rename.
     */
    const existingKeys: Set<string> =
      await NetworkDeviceRoleService.getKeysInProject(projectId);

    for (
      let index: number = 0;
      index < DEFAULT_NETWORK_DEVICE_ROLES.length;
      index++
    ) {
      const defaultRole: DefaultNetworkDeviceRole =
        DEFAULT_NETWORK_DEVICE_ROLES[index]!;

      if (
        existingNames.has(defaultRole.name) ||
        existingKeys.has(defaultRole.key)
      ) {
        continue;
      }

      const networkDeviceRole: NetworkDeviceRole = new NetworkDeviceRole();
      networkDeviceRole.name = defaultRole.name;
      networkDeviceRole.key = defaultRole.key;
      networkDeviceRole.description = defaultRole.description;
      networkDeviceRole.topologyShape = defaultRole.topologyShape;
      // Host has none: it is left empty, and drawn as its shape alone.
      if (defaultRole.topologyIcon) {
        networkDeviceRole.topologyIcon = defaultRole.topologyIcon;
      }
      networkDeviceRole.isCoreLayer = defaultRole.isCoreLayer;
      networkDeviceRole.isSnmpWalkable = defaultRole.isSnmpWalkable;
      networkDeviceRole.projectId = projectId;
      networkDeviceRole.order = index + 1;

      await NetworkDeviceRoleService.create({
        data: networkDeviceRole,
        props: {
          isRoot: true,
        },
      });
    }

    return createdItem;
  }

  private async addDefaultProjectTeams(createdItem: Model): Promise<Model> {
    // add a team member.

    // Owner Team.
    let ownerTeam: Team = new Team();
    ownerTeam.projectId = createdItem.id!;
    ownerTeam.name = "Owners";
    ownerTeam.shouldHaveAtLeastOneMember = true;
    ownerTeam.isPermissionsEditable = false;
    ownerTeam.isTeamEditable = false;
    ownerTeam.isTeamDeleteable = false;
    ownerTeam.description =
      "This team is for Project Owners. Adding team members to this team will give them root level permissions.";

    ownerTeam = await TeamService.create({
      data: ownerTeam,
      props: {
        isRoot: true,
      },
    });

    // Add current user to owners team.

    let ownerTeamMember: TeamMember = new TeamMember();
    ownerTeamMember.projectId = createdItem.id!;
    ownerTeamMember.userId = createdItem.createdByUserId!;
    ownerTeamMember.hasAcceptedInvitation = true;
    ownerTeamMember.invitationAcceptedAt = OneUptimeDate.getCurrentDate();
    ownerTeamMember.teamId = ownerTeam.id!;

    ownerTeamMember = await TeamMemberService.create({
      data: ownerTeamMember,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    // Add permissions for this team.

    const ownerPermissions: TeamPermission = new TeamPermission();
    ownerPermissions.permission = Permission.ProjectOwner;
    ownerPermissions.teamId = ownerTeam.id!;
    ownerPermissions.projectId = createdItem.id!;

    await TeamPermissionService.create({
      data: ownerPermissions,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    // Admin Team.
    const adminTeam: Team = new Team();
    adminTeam.projectId = createdItem.id!;
    adminTeam.name = "Admin";
    adminTeam.isPermissionsEditable = false;
    adminTeam.isTeamDeleteable = false;
    adminTeam.isTeamEditable = false;
    adminTeam.description =
      "This team is for Project Admins. Admins can invite members to any team and create project resources.";

    await TeamService.create({
      data: adminTeam,
      props: {
        isRoot: true,
      },
    });

    const adminPermissions: TeamPermission = new TeamPermission();
    adminPermissions.permission = Permission.ProjectAdmin;
    adminPermissions.teamId = adminTeam.id!;
    adminPermissions.projectId = createdItem.id!;

    await TeamPermissionService.create({
      data: adminPermissions,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    // Members Team.
    const memberTeam: Team = new Team();
    memberTeam.projectId = createdItem.id!;
    memberTeam.isPermissionsEditable = true;
    memberTeam.name = "Members";
    memberTeam.isTeamDeleteable = true;
    memberTeam.description =
      "This team is for project members. Members can interact with any project resources like monitors, incidents, etc.";

    await TeamService.create({
      data: memberTeam,
      props: {
        isRoot: true,
      },
    });

    const memberPermissions: TeamPermission = new TeamPermission();
    memberPermissions.permission = Permission.ProjectMember;
    memberPermissions.teamId = memberTeam.id!;
    memberPermissions.projectId = createdItem.id!;

    await TeamPermissionService.create({
      data: memberPermissions,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    await AccessTokenService.refreshUserAllPermissions(
      createdItem.createdByUserId!,
    );

    const user: User | null = await UserService.findOneById({
      id: createdItem.createdByUserId!,
      props: {
        isRoot: true,
      },
      select: {
        isEmailVerified: true,
        email: true,
      },
    });

    if (user && user.isEmailVerified) {
      await UserNotificationRuleService.addDefaultNotificationRuleForUser(
        createdItem.id!,
        user.id!,
        user.email!,
      );

      await UserNotificationSettingService.addDefaultNotificationSettingsForUser(
        user.id!,
        createdItem.id!,
      );

      await UserOnCallShiftReminderService.addDefaultReminderForUser(
        user.id!,
        createdItem.id!,
      );
    }

    return createdItem;
  }

  public clearLastActiveCache(): void {
    this.lastActiveCache.clear();
  }

  @CaptureSpan()
  public async updateLastActive(projectId: ObjectID): Promise<void> {
    const key: string = projectId.toString().toLowerCase();
    if (this.lastActiveCache.has(key)) {
      return;
    }
    /*
     * Claim the local fast memo synchronously BEFORE any await so a burst of
     * concurrent requests on this pod collapses to one check per 5-minute window.
     */
    this.lastActiveCache.set(key, true, ProjectService.LAST_ACTIVE_THROTTLE_MS);

    let claimedInGlobalCache: boolean = false;

    if (Redis.isConnected()) {
      try {
        const acquired: boolean = await GlobalCache.setStringIfNotExists(
          ProjectService.LAST_ACTIVE_CACHE_NAMESPACE,
          key,
          "1",
          {
            expiresInSeconds: ProjectService.LAST_ACTIVE_THROTTLE_SECONDS,
          },
        );

        if (!acquired) {
          return;
        }

        claimedInGlobalCache = true;
      } catch (err) {
        logger.error(
          `Failed to check Redis throttle for Project.lastActive (${key}): ${(err as Error).message}`,
        );
      }
    }

    /*
     * Hook-free single-statement UPDATE matching ProbeService.updateLastAlive:
     * skips hooks, pre-read, version bump, and updatedAt churn on the hot
     * Project row.
     */
    try {
      await this.updateColumnsByIdWithoutHooks({
        id: projectId,
        data: {
          lastActive: OneUptimeDate.getCurrentDate(),
        },
        skipUpdateDateColumn: true,
      });
    } catch (err) {
      // Drop both throttle entries so a retry can fire within the same TTL window.
      this.lastActiveCache.delete(key);

      if (claimedInGlobalCache && Redis.isConnected()) {
        try {
          await GlobalCache.deleteKey(
            ProjectService.LAST_ACTIVE_CACHE_NAMESPACE,
            key,
          );
        } catch (clearErr) {
          logger.error(
            `Failed to clear Redis throttle for Project.lastActive (${key}): ${(clearErr as Error).message}`,
          );
        }
      }

      logger.error(
        `Failed to update Project.lastActive for ${key}: ${(err as Error).message}`,
      );
    }
  }

  /**
   * Whether a master admin has blocked this project (Admin Dashboard >
   * Projects). For the checks that run on every public request - the status
   * pages and public dashboards of a blocked project answer as if they did
   * not exist (BlockedProjectStatusPages, DashboardService) - so the answer
   * is cached per server for BLOCKED_PROJECT_CACHE_TTL_MS.
   *
   * A project that does not exist is reported as not blocked: this answers
   * the blocked question only.
   *
   * Read with the project's sign-in rule, by the same statement
   * (readAccessRules): a request in a project asks both at once, and the
   * row is read once for the two.
   */
  @CaptureSpan()
  public async isProjectBlocked(projectId: ObjectID): Promise<boolean> {
    const key: string = projectId.toString().toLowerCase();

    const cached: boolean | undefined = this.blockedProjectCache.get(key);

    if (cached !== undefined) {
      return cached;
    }

    const inFlight: Promise<boolean> | undefined =
      this.blockedProjectLookups.get(key);

    if (inFlight) {
      return inFlight;
    }

    this.readAccessRules([projectId]);

    return this.blockedProjectLookups.get(key)!;
  }

  /*
   * Whether each project is blocked and its sign-in rule, kept on this
   * server as isProjectBlocked and getRequireSsoForLogin keep them, read by
   * one statement for every project of the list whose answers are not kept
   * (one per ACCESS_RULES_READ_BATCH_SIZE projects) - so a request across
   * someone's projects reads their rows once, however many there are, and
   * asks each project's questions of this server's memory after.
   *
   * A read that fails throws, and keeps nothing: the request is refused
   * with it, as it is when one project's answer cannot be read. A project
   * that does not exist is kept as not blocked, and its sign-in rule is not
   * kept - asked for, it is looked for again (getRequireSsoForLogin).
   */
  @CaptureSpan()
  public async loadAccessRules(projectIds: Array<ObjectID>): Promise<void> {
    const read: Promise<unknown> | null = this.readAccessRules(projectIds);

    if (read) {
      await read;
    }
  }

  /*
   * Reads the rows of the projects whose blocked status or sign-in rule
   * this server neither keeps nor is reading already, and puts a lookup of
   * each answer still wanted in its slot (blockedProjectLookups,
   * signInRuleLookups): a question asked while the read is on the wire
   * shares it, and an answer is kept only while its lookup is still the
   * project's current one - a block or a rule change written meanwhile
   * clears the slot (forgetBlockedStatus, forgetSignInRules), and the
   * answer read may predate that write. A project already being read for
   * one answer is read again here only for the other.
   *
   * Returns the read, or null when nothing needed reading. Every lookup it
   * puts in a slot is answered by the read: a read that fails fails them,
   * and whoever asked through one is told.
   */
  private readAccessRules(
    projectIds: Array<ObjectID>,
  ): Promise<Map<string, Model>> | null {
    const wanted: Map<
      string,
      { projectId: ObjectID; isBlockedWanted: boolean; isRuleWanted: boolean }
    > = new Map();

    for (const projectId of projectIds) {
      const key: string = projectId.toString().toLowerCase();

      if (wanted.has(key)) {
        continue;
      }

      const isBlockedWanted: boolean =
        this.blockedProjectCache.get(key) === undefined &&
        !this.blockedProjectLookups.has(key);

      const isRuleWanted: boolean =
        !this.signInRuleCache.get(key) && !this.signInRuleLookups.has(key);

      if (isBlockedWanted || isRuleWanted) {
        wanted.set(key, { projectId, isBlockedWanted, isRuleWanted });
      }
    }

    if (wanted.size === 0) {
      return null;
    }

    const read: Promise<Map<string, Model>> = this.readAccessRuleRows(
      Array.from(wanted.values()).map(
        (entry: { projectId: ObjectID }): ObjectID => {
          return entry.projectId;
        },
      ),
    );

    for (const [key, entry] of wanted) {
      if (entry.isBlockedWanted) {
        const lookup: Promise<boolean> = read
          .then((rows: Map<string, Model>): boolean => {
            const isBlocked: boolean = Boolean(rows.get(key)?.isBlocked);

            // Only while this lookup is still the current one (see above).
            if (this.blockedProjectLookups.get(key) === lookup) {
              this.blockedProjectCache.set(
                key,
                isBlocked,
                BLOCKED_PROJECT_CACHE_TTL_MS,
              );
            }

            return isBlocked;
          })
          .finally((): void => {
            if (this.blockedProjectLookups.get(key) === lookup) {
              this.blockedProjectLookups.delete(key);
            }
          });

        this.blockedProjectLookups.set(key, lookup);

        // Its failure is the read's, told to whoever asked through it.
        lookup.catch((): void => {});
      }

      if (entry.isRuleWanted) {
        const lookup: Promise<ProjectSignInRule> = read
          .then((rows: Map<string, Model>): ProjectSignInRule => {
            const project: Model | undefined = rows.get(key);

            if (!project) {
              /*
               * Don't cache "not found" — let the caller decide how to
               * handle it, by the refusal's type (#11704).
               */
              throw new ProjectGoneException(key);
            }

            const rule: ProjectSignInRule = {
              requireSsoForLogin: Boolean(project.requireSsoForLogin),
              requireSsoWithSsoProviderId: project.requireSsoWithSsoProviderId
                ? project.requireSsoWithSsoProviderId.toString()
                : null,
            };

            // Only while this read is still the current one (see signInRuleLookups).
            if (this.signInRuleLookups.get(key) === lookup) {
              this.signInRuleCache.set(key, rule, SIGN_IN_RULE_CACHE_TTL_MS);
            }

            return rule;
          })
          .finally((): void => {
            if (this.signInRuleLookups.get(key) === lookup) {
              this.signInRuleLookups.delete(key);
            }
          });

        this.signInRuleLookups.set(key, lookup);

        lookup.catch((): void => {});
      }
    }

    return read;
  }

  /*
   * The rows of these projects that exist, with what isProjectBlocked and
   * getRequireSsoForLogin answer from - by lower-cased id. One project is
   * read by its id; more, ACCESS_RULES_READ_BATCH_SIZE at a time by one
   * statement each.
   */
  private async readAccessRuleRows(
    projectIds: Array<ObjectID>,
  ): Promise<Map<string, Model>> {
    const rows: Map<string, Model> = new Map<string, Model>();

    if (projectIds.length === 1) {
      const projectId: ObjectID = projectIds[0]!;

      const project: Model | null = await this.findOneById({
        id: projectId,
        select: {
          isBlocked: true,
          requireSsoForLogin: true,
          requireSsoWithSsoProviderId: true,
        },
        props: { isRoot: true, ignoreHooks: true },
      });

      if (project) {
        rows.set(projectId.toString().toLowerCase(), project);
      }

      return rows;
    }

    for (
      let start: number = 0;
      start < projectIds.length;
      start += ACCESS_RULES_READ_BATCH_SIZE
    ) {
      const batch: Array<ObjectID> = projectIds.slice(
        start,
        start + ACCESS_RULES_READ_BATCH_SIZE,
      );

      const projects: Array<Model> = await this.findBy({
        query: {
          _id: QueryHelper.any(batch),
        },
        select: {
          _id: true,
          isBlocked: true,
          requireSsoForLogin: true,
          requireSsoWithSsoProviderId: true,
        },
        limit: batch.length,
        skip: 0,
        props: { isRoot: true, ignoreHooks: true },
      });

      for (const project of projects) {
        if (project.id) {
          rows.set(project.id.toString().toLowerCase(), project);
        }
      }
    }

    return rows;
  }

  // Drops this server's answer, so the next request reads the row.
  public forgetBlockedStatus(projectId: ObjectID): void {
    const key: string = projectId.toString().toLowerCase();

    this.blockedProjectCache.delete(key);
    this.blockedProjectLookups.delete(key);
  }

  /**
   * Returns whether the given project requires SSO to sign in. Cached for
   * 60s in-process — middleware calls this on every authenticated request.
   * Throws when the project does not exist, and when it cannot be read.
   */
  @CaptureSpan()
  public async getRequireSsoForLogin(projectId: ObjectID): Promise<boolean> {
    return (await this.getSignInRule(projectId)).requireSsoForLogin;
  }

  /**
   * Returns the specific SSO provider id a project requires for SSO-enforced
   * login, or null when any trusted provider is acceptable. Read with
   * `getRequireSsoForLogin`, by the same query and kept with it for 60s, so
   * the enforce path stays one query. Throws when the project does not
   * exist, and when it cannot be read: null is only ever the project's
   * answer.
   */
  @CaptureSpan()
  public async getRequireSsoWithSsoProviderId(
    projectId: ObjectID,
  ): Promise<ObjectID | null> {
    const requiredProviderId: string | null = (
      await this.getSignInRule(projectId)
    ).requireSsoWithSsoProviderId;

    return requiredProviderId ? new ObjectID(requiredProviderId) : null;
  }

  /*
   * A project's sign-in rule, kept for SIGN_IN_RULE_CACHE_TTL_MS, or read
   * from its row - with whether it is blocked (readAccessRules), by one read
   * for every caller asking at once. A read that fails, or finds no project,
   * throws to each of them and keeps nothing.
   */
  private getSignInRule(projectId: ObjectID): Promise<ProjectSignInRule> {
    const key: string = projectId.toString().toLowerCase();
    const cached: ProjectSignInRule | undefined = this.signInRuleCache.get(key);

    if (cached) {
      return Promise.resolve(cached);
    }

    const inFlight: Promise<ProjectSignInRule> | undefined =
      this.signInRuleLookups.get(key);

    if (inFlight) {
      return inFlight;
    }

    this.readAccessRules([projectId]);

    return this.signInRuleLookups.get(key)!;
  }

  /*
   * The project's owners: the members who hold Project Owner, by the rule
   * every permission check follows (TeamPermissionHolders, the people-side
   * twin of CallerPermission). Owner emails - plan changes, the plan
   * cut-off notice, AI limits and credits, low balances - and the owner jobs
   * that fall back to the project's owners all read this list, so a member
   * whose team blocks Project Owner is not told as an owner, whatever an
   * owner team they also belong to allows.
   */
  @CaptureSpan()
  public async getOwners(projectId: ObjectID): Promise<Array<User>> {
    return await this.getUsersHolding(projectId, Permission.ProjectOwner);
  }

  /*
   * The people who hold `permission` in the project, as getOwners reads
   * Project Owner for it: every team row of the project for the permission
   * (allows and blocks), the accepted members of those teams, and each
   * person once. An automatic response policy pages the project's Security
   * Admins at its hourly limit (#10350) through it.
   */
  @CaptureSpan()
  public async getUsersHolding(
    projectId: ObjectID,
    permission: Permission,
  ): Promise<Array<User>> {
    if (!projectId) {
      throw new BadDataException(
        "The request did not say which project to read, so nobody was read. Say which project, then try again.",
      );
    }

    // Every team row of the project for Project Owner: allows and blocks.
    const teamPermissions: Array<TeamPermission> =
      await TeamPermissionService.findBy({
        query: {
          projectId: projectId,
          permission: permission,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        select: {
          teamId: true,
          permission: true,
          isBlockPermission: true,
          scope: true,
          labels: {
            _id: true,
          },
        },
      });

    // Nobody holds it without a team that allows it.
    const isAnyTeamAllowed: boolean = teamPermissions.some(
      (row: TeamPermission): boolean => {
        return row.isBlockPermission !== true;
      },
    );

    if (!isAnyTeamAllowed) {
      return [];
    }

    const teamIds: Array<ObjectID> = [];

    for (const row of teamPermissions) {
      if (
        row.teamId &&
        !teamIds.some((teamId: ObjectID): boolean => {
          return teamId.toString() === row.teamId!.toString();
        })
      ) {
        teamIds.push(row.teamId);
      }
    }

    /*
     * Accepted rows only, of every team with a row: the allowing teams name
     * who may be an owner, the blocking ones who may not. A pending
     * invitation grants nothing and takes nothing away - a member's
     * permissions are built from the teams they accepted - and it comes with
     * no notification settings, so the owner jobs that fall back to this
     * list recorded such invitees as notified while nothing reached them, and
     * the owner emails sent from here reached someone who never joined.
     */
    const memberships: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        projectId: projectId,
        teamId: QueryHelper.any(teamIds),
        hasAcceptedInvitation: true,
      },
      props: {
        isRoot: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      select: {
        _id: true,
        teamId: true,
        userId: true,
        user: {
          _id: true,
          email: true,
          name: true,
          timezone: true,
          clockFormat: true,
        } as Select<User>,
      },
    });

    const holderIds: Array<string> = TeamPermissionHolders.getHolderIds({
      permission: permission,
      rows: teamPermissions
        .filter((row: TeamPermission): boolean => {
          return Boolean(row.teamId);
        })
        .map((row: TeamPermission): TeamPermissionRow => {
          return {
            teamId: row.teamId!,
            permission: row.permission || permission,
            isBlockPermission: row.isBlockPermission,
            labelIds: (row.labels || []).map((label: Label): ObjectID => {
              return label.id!;
            }),
            scope: row.scope,
          };
        }),
      memberships: memberships
        .map((membership: TeamMember): TeamMembershipRow | null => {
          const userId: ObjectID | undefined =
            membership.userId || membership.user?.id || undefined;

          if (!membership.teamId || !userId) {
            return null;
          }

          return { teamId: membership.teamId, userId: userId };
        })
        .filter((row: TeamMembershipRow | null): row is TeamMembershipRow => {
          return row !== null;
        }),
    });

    // Each owner once, as their first membership names them.
    const owners: Array<User> = [];

    for (const holderId of holderIds) {
      const membership: TeamMember | undefined = memberships.find(
        (candidate: TeamMember): boolean => {
          return (
            (candidate.userId || candidate.user?.id)?.toString() === holderId
          );
        },
      );

      if (membership?.user) {
        owners.push(membership.user);
      }
    }

    return owners;
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    /*
     * if user has no project id, then he should not be able to access any project.
     * Master admins should be able to access all projects.
     */
    if (
      !findBy.props.isRoot &&
      !findBy.props.isMasterAdmin &&
      (!findBy.props.userGlobalAccessPermission?.projectIds ||
        findBy.props.userGlobalAccessPermission?.projectIds.length === 0)
    ) {
      findBy.props.isRoot = true;
      findBy.query._id = ObjectID.getZeroObjectID().toString(); // should not get any projects.
    }

    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * Everything onDeleteSuccess needs has to be read here: projects are hard
     * deleted, so by the time that hook runs there is nothing left to query.
     * The extra columns beyond the billing ones are the snapshot that goes
     * into DeletedProject for customer outreach.
     */
    const projects: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
        name: true,
        slug: true,
        createdAt: true,
        planName: true,
        paymentProviderPlanId: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionStatus: true,
        paymentProviderSubscriptionSeats: true,
        trialEndsAt: true,
        currentActiveMonitorsCount: true,
        billingMarketplace: true,
        isBlocked: true,
        createdByUserId: true,
        createdByUser: {
          name: true,
          email: true,
          companyName: true,
          companyPhoneNumber: true,
          companySize: true,
          jobRole: true,
        },
      },
    );

    /*
     * A marketplace bills a project's usage by the hour, after the hour:
     * what it used since the last hourly report, and the balance top-ups
     * bought since, are billed now, while the project is still here to be
     * priced. Once it is gone its purchase is unlinked (onDeleteSuccess), and
     * nothing would bill that time. The marketplace billing is the
     * enterprise module's (ProjectBillingHooks); the delete never waits on,
     * or fails because of, a marketplace.
     */
    const projectsBeingDeleted: Array<ProjectBillingState> = projects
      .filter((project: Model): boolean => {
        return Boolean(project.id);
      })
      .map((project: Model): ProjectBillingState => {
        return {
          projectId: project.id!,
          billingMarketplace: project.billingMarketplace || null,
        };
      });

    if (IsBillingEnabled && projectsBeingDeleted.length > 0) {
      const billingHooks: ProjectBillingHooks | null =
        EnterpriseEdition.getProjectBillingHooks();

      if (billingHooks) {
        try {
          await billingHooks.beforeProjectsDelete(projectsBeingDeleted);
        } catch (err) {
          logger.error(err);
        }
      }
    }

    return { deleteBy, carryForward: projects };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<Model>> {
    /*
     * Record the deleted project first. Everything else in this hook can throw
     * - Stripe in particular - and the customer we would want to follow up
     * with is exactly the one whose deletion hit an error.
     *
     * Only the projects that were really deleted are recorded: onBeforeDelete
     * snapshots everything the query matched, which is a superset once
     * permissions narrow the delete.
     */
    const deletedProjectIds: Set<string> = new Set<string>(
      itemIdsBeforeDelete.map((id: ObjectID) => {
        return id.toString();
      }),
    );

    for (const project of onDelete.carryForward) {
      if (project.id && !deletedProjectIds.has(project.id.toString())) {
        continue;
      }

      try {
        await DeletedProjectService.logProjectDeletion({
          project: project,
          deletedByUserId:
            onDelete.deleteBy.deletedByUser?.id ||
            onDelete.deleteBy.props.userId,
          deletionReason: onDelete.deleteBy.deletionReason,
        });
      } catch (err) {
        /*
         * The project is already gone. Failing the request now would tell the
         * customer their delete did not work when it did.
         */
        logger.error(err);
      }
    }

    if (NotificationSlackWebhookOnDeleteProject) {
      for (const project of onDelete.carryForward) {
        // As above: only a project that was really deleted is announced.
        if (project.id && !deletedProjectIds.has(project.id.toString())) {
          continue;
        }

        await this.sendProjectDeletedSlackNotification({
          project: project,
          deletionReason: onDelete.deleteBy.deletionReason,
        });
      }
    }

    // get project id
    if (IsBillingEnabled) {
      for (const project of onDelete.carryForward) {
        if (project.paymentProviderSubscriptionId) {
          await BillingService.cancelSubscription(
            project.paymentProviderSubscriptionId,
          );
        }

        if (project.paymentProviderMeteredSubscriptionId) {
          await BillingService.cancelSubscription(
            project.paymentProviderMeteredSubscriptionId,
          );
        }
      }

      /*
       * The marketplace billing in the enterprise module hears of every
       * project that was really deleted (ProjectBillingHooks). A Vercel
       * resource IS its project, so it is deleted on Vercel too, which takes
       * its environment variables out of the Vercel projects connected to it.
       * A marketplace purchase that paid for a deleted project stops being
       * reported against it: its last usage was billed before the delete
       * (onBeforeDelete). The purchase itself is the buyer's, on the
       * marketplace: it is cancelled there, or linked to another project
       * from the marketplace's "manage" link.
       */
      const billingHooks: ProjectBillingHooks | null =
        EnterpriseEdition.getProjectBillingHooks();

      if (billingHooks && itemIdsBeforeDelete.length > 0) {
        try {
          await billingHooks.afterProjectsDelete(
            itemIdsBeforeDelete.map(
              (deletedProjectId: ObjectID): ProjectBillingState => {
                const snapshot: Model | undefined = onDelete.carryForward.find(
                  (project: Model): boolean => {
                    return (
                      project.id?.toString() === deletedProjectId.toString()
                    );
                  },
                );

                return {
                  projectId: deletedProjectId,
                  billingMarketplace: snapshot?.billingMarketplace || null,
                };
              },
            ),
          );
        } catch (err) {
          logger.error(err);
        }
      }
    }

    return onDelete;
  }

  /*
   * Tells the operator's Slack channel (NOTIFICATION_SLACK_WEBHOOK_ON_DELETED
   * _PROJECT) that a project was deleted, with the feedback its owner gave
   * for deleting it (OperatorSlackNotice).
   *
   * The project is gone already, so nothing here may fail the delete or keep
   * its subscription from being cancelled after it: a payment provider that
   * does not answer leaves the status the project last had, and the message
   * is posted in the background. The status is read before the
   * subscription is cancelled, so it says what the customer was paying for.
   */
  private async sendProjectDeletedSlackNotification(data: {
    project: Model;
    deletionReason?: string | undefined;
  }): Promise<void> {
    if (!NotificationSlackWebhookOnDeleteProject) {
      return;
    }

    const project: Model = data.project;

    let subscriptionStatus: string | null =
      project.paymentProviderSubscriptionStatus?.toString() || null;

    if (IsBillingEnabled && project.paymentProviderSubscriptionId) {
      try {
        subscriptionStatus =
          (
            await BillingService.getSubscriptionStatus(
              project.paymentProviderSubscriptionId,
            )
          )?.toString() || subscriptionStatus;
      } catch (err) {
        logger.error(
          `Could not read the subscription status of deleted project ${project.id?.toString()} for its Slack message: ${err}`,
          { projectId: project.id?.toString() } as LogAttributes,
        );
      }
    }

    let text: string;

    try {
      text = OperatorSlackNotice.getProjectDeletedText({
        project: project,
        subscriptionStatus: subscriptionStatus,
        deletionReason: data.deletionReason,
      });
    } catch (err) {
      logger.error(
        `Could not write the Slack message for deleted project ${project.id?.toString()}: ${err}`,
        { projectId: project.id?.toString() } as LogAttributes,
      );
      return;
    }

    void OperatorSlackNotice.post({
      webhookUrl: NotificationSlackWebhookOnDeleteProject,
      text: text,
      about: "project deletion",
      projectId: project.id,
    });
  }

  @CaptureSpan()
  public async getCurrentPlan(projectId: ObjectID): Promise<CurrentPlan> {
    if (!IsBillingEnabled) {
      return { plan: null, isSubscriptionUnpaid: false };
    }

    const cacheKey: string = projectId.toString();
    const cached: CurrentPlan | undefined = this.currentPlanCache.get(cacheKey);
    if (cached !== undefined) {
      return cached;
    }

    const planChangesBeforeRead: number = this.currentPlanChanges;

    const project: Model | null = await this.findOneById({
      id: projectId,
      select: {
        paymentProviderPlanId: true,
        paymentProviderSubscriptionStatus: true,
        paymentProviderMeteredSubscriptionStatus: true,
        activeMonitorsLimit: true,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    if (!project) {
      // Don't cache "not found" — let the caller surface a fresh error.
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    if (!project.paymentProviderPlanId) {
      // Don't cache "no plan" — the project may be mid-onboarding.
      throw new BadDataException(ProjectBillingRefusals.noPlanYet);
    }

    const plan: PlanType = SubscriptionPlan.getPlanType(
      project.paymentProviderPlanId,
      getAllEnvVars(),
    );

    const result: CurrentPlan = {
      plan: plan,
      /*
       * Read from the stored statuses alone (SubscriptionStatusUtil), so plan
       * gating never needs the payment provider - or the enterprise module.
       */
      isSubscriptionUnpaid:
        !SubscriptionStatusUtil.isSubscriptionActive(
          project.paymentProviderSubscriptionStatus!,
        ) ||
        !SubscriptionStatusUtil.isSubscriptionActive(
          project.paymentProviderMeteredSubscriptionStatus!,
        ),
    };

    const activeMonitorsLimit: number | null =
      ActiveMonitorLimitUtil.getProjectLimit(project.activeMonitorsLimit);

    if (activeMonitorsLimit !== null) {
      result.activeMonitorsLimit = activeMonitorsLimit;
    }
    if (planChangesBeforeRead === this.currentPlanChanges) {
      this.currentPlanCache.set(
        cacheKey,
        result,
        ProjectService.CURRENT_PLAN_CACHE_TTL_MS,
      );
    }

    return result;
  }

  /*
   * Drop this server's cached plan of the project, so the next request
   * reads the plan just written - and keep a read already under way from
   * caching the plan it read before the change (currentPlanChanges). Other
   * servers keep theirs until it expires (CURRENT_PLAN_CACHE_TTL_MS).
   */
  public forgetCurrentPlan(projectId: ObjectID): void {
    this.currentPlanChanges++;
    this.currentPlanCache.delete(projectId.toString());
  }

  /*
   * Record that one of the project's own daily AI limits stopped OneUptime
   * AI at `now`, if it had not yet that UTC day. True only for the one call
   * that writes it - the first of the day for that limit - which is the
   * caller that tells the project's owners (ProjectAiDailyLimitOwnerNotice):
   * everyone else gets false, whatever moment of the day they ask.
   *
   * One statement: the condition and the write are a single UPDATE, so two
   * servers refusing AI calls at the same moment cannot both win. A passive
   * bookkeeping write - no hooks, no version or updatedAt bump - on a column
   * the API never reads.
   */
  @CaptureSpan()
  public async markAiDailyLimitReached(data: {
    projectId: ObjectID;
    limit: ProjectAiDailyLimit;
    now: Date;
  }): Promise<boolean> {
    const column: ProjectAiDailyLimitReachedAtColumn =
      PROJECT_AI_DAILY_LIMIT_REACHED_AT_COLUMNS[data.limit];

    const sql: string = `WITH "updated" AS (UPDATE "Project" SET "${column}" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL AND ("${column}" IS NULL OR "${column}" < $3) RETURNING "_id") SELECT "_id" FROM "updated"`;

    const result: unknown = await this.getRepository().manager.query(sql, [
      data.now,
      data.projectId.toString(),
      ProjectAiDailyLimits.getDayStart(data.now),
    ]);

    return Array.isArray(result) && result.length > 0;
  }

  /*
   * Record that the project's owners are told its AI credits are used up,
   * unless they were since the credits were last added. True only for the
   * one caller that writes it - the first AI call refused, or found unable
   * to run, once the credits ran out - which is the caller that emails them
   * (Server/Utils/AI/AiCreditsUsedUpOwnerNotice); every other caller, on any
   * server, gets false. Every recharge clears the flag (AIBillingService), as
   * does a master admin adding credits (adjustBalance), so the next time the
   * credits run out the owners are told again.
   *
   * One statement, like markAiDailyLimitReached: the condition and the write
   * are a single UPDATE, so two servers refusing AI calls at the same moment
   * cannot both win. A passive bookkeeping write - no hooks, no version or
   * updatedAt bump - on a column the API never reads; a deleted project is
   * never told.
   */
  @CaptureSpan()
  public async claimAiCreditsUsedUpNotice(
    projectId: ObjectID,
  ): Promise<boolean> {
    return await this.claimOwnerNotice({
      projectId,
      column: "lowAiBalanceNotificationSentToOwners",
    });
  }

  /*
   * Record that the project's owners are told its balance for SMS, calls,
   * WhatsApp and Telegram could not pay for a message, unless they were since
   * the balance was last added to. True only for the one caller that writes
   * it - the first message not sent for want of balance - which is the one
   * that emails them (SmsService, CallService, WhatsAppService,
   * TelegramService); every other caller, on any server, gets false. Every
   * recharge clears the flag in the statement that adds the balance
   * (creditSmsOrCallBalanceInUSDCents), as does a master admin adding
   * balance (adjustBalance), so the next time it runs out the owners are
   * told again.
   *
   * It used to be read with the project and written back afterwards, so the
   * messages of a paging storm that found the balance used up together each
   * read "not told yet", and each emailed every owner.
   */
  @CaptureSpan()
  public async claimSmsOrCallLowBalanceNotice(
    projectId: ObjectID,
  ): Promise<boolean> {
    return await this.claimOwnerNotice({
      projectId,
      column: "lowCallAndSMSBalanceNotificationSentToOwners",
    });
  }

  /*
   * One owners' notice flag, claimed in one statement: the condition and the
   * write are a single UPDATE, so two servers cannot both win. A passive
   * bookkeeping write - no hooks, no version or updatedAt bump - on a column
   * the API never reads; a deleted project is never told.
   */
  private async claimOwnerNotice(data: {
    projectId: ObjectID;
    column:
      | "lowAiBalanceNotificationSentToOwners"
      | "lowCallAndSMSBalanceNotificationSentToOwners";
  }): Promise<boolean> {
    const sql: string = `WITH "updated" AS (UPDATE "Project" SET "${data.column}" = true WHERE "_id" = $1 AND "deletedAt" IS NULL AND "${data.column}" = false RETURNING "_id") SELECT "_id" FROM "updated"`;

    const result: unknown = await this.getRepository().manager.query(sql, [
      data.projectId.toString(),
    ]);

    return Array.isArray(result) && result.length > 0;
  }

  /*
   * A recharge of the project's balance for SMS, calls, WhatsApp and
   * Telegram, once the card is charged: the amount is added to whatever the
   * balance is now, in one statement that answers what it became. The
   * owners' notices about it are re-armed in the same statement: the next
   * time it runs low, or a charge fails, or a channel is off, they are told
   * again.
   *
   * It used to be "the balance read before the charge, plus the amount",
   * written back after the payment provider answered - which lost the cost
   * of every message sent meanwhile, and let a second recharge running at
   * the same moment overwrite the first one's credit, so a card charged
   * twice was credited once.
   */
  @CaptureSpan()
  public async creditSmsOrCallBalanceInUSDCents(data: {
    projectId: ObjectID;
    amountInUSDCents: number;
  }): Promise<number> {
    ProjectService.assertWholeCents(data.amountInUSDCents);

    const balance: number | null = await this.addToSmsOrCallBalance({
      projectId: data.projectId,
      deltaInUSDCents: data.amountInUSDCents,
      set: ProjectService.getBalanceNotificationFlagResets(
        ProjectBalanceType.SmsOrCall,
      ),
    });

    if (balance === null) {
      throw new BadDataException(
        getProjectGoneMessage(data.projectId.toString()),
      );
    }

    return balance;
  }

  /*
   * What one SMS, call, WhatsApp or Telegram message cost, taken from the
   * project's balance once it was handed to the provider: in one statement,
   * from whatever the balance is now, answering what it became (null when
   * the project is gone). It used to be "the balance read before sending,
   * less the cost", written back afterwards - so of the messages a paging
   * storm sent together, all but one went unpaid, and a recharge landing in
   * between was written over.
   *
   * Messages that find just enough left at the same moment can take the
   * balance below zero: the cost is owed rather than forgiven, and the next
   * message waits for balance. A message that went out also re-arms the
   * owners' "channel is off" notice, as it always has.
   */
  @CaptureSpan()
  public async deductSmsOrCallBalanceInUSDCents(data: {
    projectId: ObjectID;
    amountInUSDCents: number;
  }): Promise<number | null> {
    ProjectService.assertWholeCents(data.amountInUSDCents);

    return await this.addToSmsOrCallBalance({
      projectId: data.projectId,
      // Never -0: nothing taken is nothing taken.
      deltaInUSDCents: -data.amountInUSDCents || 0,
      set: {
        notEnabledSmsOrCallNotificationSentToOwners: false,
      },
    });
  }

  private async addToSmsOrCallBalance(data: {
    projectId: ObjectID;
    deltaInUSDCents: number;
    set: QueryDeepPartialEntity<Model>;
  }): Promise<number | null> {
    const values: Partial<Record<keyof Model, number>> | null =
      await this.atomicAddToColumnsByIdAndGetValuesWithoutHooks({
        id: data.projectId,
        add: {
          smsOrCallCurrentBalanceInUSDCents: data.deltaInUSDCents,
        },
        set: data.set,
      });

    if (!values) {
      return null;
    }

    return values.smsOrCallCurrentBalanceInUSDCents ?? null;
  }

  // An amount of a balance: whole, non-negative cents.
  private static assertWholeCents(amountInUSDCents: number): void {
    if (
      typeof amountInUSDCents !== "number" ||
      !Number.isInteger(amountInUSDCents) ||
      amountInUSDCents < 0
    ) {
      throw new BadDataException(
        `${amountInUSDCents} is not a whole, non-negative number of cents, so the balance was not changed.`,
      );
    }
  }

  /*
   * Claim the one-time notice to a project's owners that its plan stops its
   * API keys or limits its SCIM connections (PlanDowngradeOwnerNotice): true
   * only for the one call that writes planCutoffNoticeSentAt, while it is
   * still empty - so the owners of a project already told, by a plan change
   * or by an earlier run, are not told again, and two workers running the
   * notice at once cannot both win. One statement, like
   * markAiDailyLimitReached: a passive bookkeeping write, no hooks, on a
   * column the API never reads; a deleted project is never told.
   */
  @CaptureSpan()
  public async claimPlanCutoffNotice(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<boolean> {
    const sql: string = `WITH "updated" AS (UPDATE "Project" SET "planCutoffNoticeSentAt" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL AND "planCutoffNoticeSentAt" IS NULL RETURNING "_id") SELECT "_id" FROM "updated"`;

    const result: unknown = await this.getRepository().manager.query(sql, [
      data.now,
      data.projectId.toString(),
    ]);

    return Array.isArray(result) && result.length > 0;
  }

  /*
   * Give back a claim (claimPlanCutoffNotice) whose notice could not be
   * sent, so a later run tells the owners after all. Only the claim made at
   * `claimedAt` is given back: one written since stays.
   */
  @CaptureSpan()
  public async releasePlanCutoffNotice(data: {
    projectId: ObjectID;
    claimedAt: Date;
  }): Promise<void> {
    await this.getRepository().manager.query(
      `UPDATE "Project" SET "planCutoffNoticeSentAt" = NULL WHERE "_id" = $1 AND "planCutoffNoticeSentAt" = $2`,
      [data.projectId.toString(), data.claimedAt],
    );
  }

  /*
   * Record that the project's owners were told now - a plan change stopped
   * its API keys or limited its SCIM connections - whether or not they were
   * told before.
   */
  @CaptureSpan()
  public async markPlanCutoffNoticeSent(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<void> {
    await this.getRepository().manager.query(
      `UPDATE "Project" SET "planCutoffNoticeSentAt" = $1 WHERE "_id" = $2`,
      [data.now, data.projectId.toString()],
    );
  }

  @CaptureSpan()
  public async sendEmailToProjectOwners(
    projectId: ObjectID,
    subject: string,
    message: string,
  ): Promise<void> {
    const owners: Array<User> = await this.getOwners(projectId);

    if (owners.length === 0) {
      return;
    }

    for (const owner of owners) {
      this.sendOwnerEmail({
        projectId: projectId,
        owner: owner,
        subject: subject,
        message: message,
      }).catch((err: Error) => {
        logger.error(err, {
          projectId: projectId?.toString(),
        } as LogAttributes);
      });
    }
  }

  /*
   * sendEmailToProjectOwners, for a notice that must know it went out: sends
   * the email to each of the owners given (read with getOwners), waits until
   * the mail service has taken each one, and says how many it took. For a
   * notice sent from a process that exits as soon as it is done - a one-time
   * notice run by the migrate Job - an email not handed over by then would
   * never leave. Never throws: an email the mail service refused, could not
   * be reached for, or did not take within OWNER_EMAIL_TIMEOUT_IN_MS, is
   * logged and not counted - so a mail service that hangs never holds the
   * run up for longer than that.
   */
  @CaptureSpan()
  public async sendEmailToOwnersAndWait(data: {
    projectId: ObjectID;
    owners: Array<User>;
    subject: string;
    message: string;
  }): Promise<number> {
    let delivered: number = 0;

    for (const owner of data.owners) {
      try {
        const response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse =
          await this.sendOwnerEmail({
            projectId: data.projectId,
            owner: owner,
            subject: data.subject,
            message: data.message,
            timeoutInMs: OWNER_EMAIL_TIMEOUT_IN_MS,
          });

        if (response instanceof HTTPErrorResponse) {
          logger.error(
            `The mail service refused an owner email of project ${data.projectId.toString()}: ${response.message}`,
            {
              projectId: data.projectId.toString(),
            } as LogAttributes,
          );
          continue;
        }

        delivered++;
      } catch (err) {
        logger.error(err, {
          projectId: data.projectId.toString(),
        } as LogAttributes);
      }
    }

    return delivered;
  }

  // One owner's email, as the owner emails above send it.
  private sendOwnerEmail(data: {
    projectId: ObjectID;
    owner: User;
    subject: string;
    message: string;
    timeoutInMs?: number | undefined;
  }): Promise<HTTPResponse<EmptyResponseData> | HTTPErrorResponse> {
    return MailService.sendMail(
      {
        toEmail: data.owner.email!,
        templateType: EmailTemplateType.SimpleMessage,
        vars: {
          subject: data.subject,
          message: data.message,
        },
        subject: data.subject,
        isSubjectLiteral: true,
      },
      {
        projectId: data.projectId,
        userId: data.owner.id!,
        ...(data.timeoutInMs ? { timeoutInMs: data.timeoutInMs } : {}),
      },
    );
  }

  /**
   * Record seat synchronization state only for the subscription that was read.
   * The normal update path locates rows first and then writes by id, which can
   * overwrite a replacement subscription's state during a concurrent plan change.
   */
  @CaptureSpan()
  public async updateSubscriptionSeats(data: {
    projectId: ObjectID;
    subscriptionId: string;
    planId: string;
    seats: number | null;
  }): Promise<number> {
    const result: UpdateResult = await this.getRepository().update(
      {
        _id: data.projectId.toString(),
        paymentProviderSubscriptionId: data.subscriptionId,
        paymentProviderPlanId: data.planId,
        deletedAt: IsNull(),
      },
      {
        paymentProviderSubscriptionSeats:
          data.seats === null
            ? () => {
                return "NULL";
              }
            : data.seats,
        version: () => {
          return '"version" + 1';
        },
      },
    );

    return result.affected || 0;
  }

  @CaptureSpan()
  public async reactiveSubscription(projectId: ObjectID): Promise<void> {
    logger.debug("Reactivating subscription for project " + projectId, {
      projectId: projectId?.toString(),
    } as LogAttributes);

    const project: Model | null = await this.findOneById({
      id: projectId!,
      props: {
        isRoot: true,
      },
      select: {
        _id: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderSubscriptionSeats: true,
        paymentProviderPlanId: true,
        trialEndsAt: true,
      },
    });

    if (!project) {
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    if (!project.paymentProviderCustomerId) {
      throw new BadDataException(ProjectBillingRefusals.noCustomer);
    }

    if (!project.paymentProviderSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noSubscription);
    }

    if (!project.paymentProviderMeteredSubscriptionId) {
      throw new BadDataException(ProjectBillingRefusals.noUsageSubscription);
    }

    /*
     * A pending seat synchronization leaves the acknowledged count empty.
     * Reactivation can still use the memberships already stored in the project.
     */
    const seats: number =
      project.paymentProviderSubscriptionSeats ??
      (await TeamMemberService.getUniqueTeamMemberCountInProject(projectId));

    if (!seats) {
      throw new BadDataException(ProjectBillingRefusals.noSeats);
    }

    if (!project.paymentProviderPlanId) {
      throw new BadDataException(ProjectBillingRefusals.noPlan);
    }

    const subscriptionPlan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(
        project.paymentProviderPlanId,
        getAllEnvVars(),
      );

    if (!subscriptionPlan) {
      throw new BadDataException(
        getUnknownPlanMessage(
          SubscriptionPlan.getSubscriptionPlans(getAllEnvVars()).map(
            (subscriptionPlan: SubscriptionPlan): string => {
              return subscriptionPlan.getName();
            },
          ),
        ),
      );
    }

    /*
     * Reactivating goes through changePlan, and it is the one caller that
     * genuinely lands on its recreate path: the subscriptions being reactivated
     * are not live, so there is nothing to update and new ones are created. A
     * trial the project still has to run therefore has to be carried onto the
     * replacements explicitly. Otherwise a customer whose trial a master admin
     * extended as a goodwill gesture loses the extension the moment their
     * subscription is reactivated, and is billed right away.
     *
     * A trial that has already lapsed is not revived: reactivation is not the
     * place to hand out free service.
     */
    const endTrialAt: Date | undefined =
      project.trialEndsAt && OneUptimeDate.isInTheFuture(project.trialEndsAt)
        ? project.trialEndsAt
        : undefined;

    const result: {
      subscriptionId: string;
      meteredSubscriptionId: string;
      trialEndsAt?: Date | undefined;
      subscriptionIdsPendingCancellation: Array<string>;
    } = await BillingService.changePlan({
      projectId: project.id as ObjectID,
      subscriptionId: project.paymentProviderSubscriptionId,
      meteredSubscriptionId: project.paymentProviderMeteredSubscriptionId,
      serverMeteredPlans: MeteredPlanUtil.getAllMeteredPlans(),
      newPlan: subscriptionPlan,
      quantity: seats,
      isYearly: SubscriptionPlan.isYearlyPlan(project.paymentProviderPlanId),
      endTrialAt: endTrialAt,
    });

    // refresh subscription status.
    const subscriptionState: SubscriptionStatus | null =
      await this.findSubscriptionStatus(result.subscriptionId as string);

    /*
     * The metered subscription changePlan returns, not the one the project row
     * still points at. When changePlan replaced the subscriptions the old id
     * names a cancelled subscription, and its status would be persisted against
     * the new one.
     */
    const meteredSubscriptionState: SubscriptionStatus | null =
      await this.findSubscriptionStatus(result.meteredSubscriptionId as string);

    // now update project with new subscription id.

    const updateData: QueryDeepPartialEntity<Model> = {
      paymentProviderSubscriptionId: result.subscriptionId,
      paymentProviderMeteredSubscriptionId: result.meteredSubscriptionId,
    };

    if (subscriptionState) {
      updateData.paymentProviderSubscriptionStatus = subscriptionState;
    }

    if (meteredSubscriptionState) {
      updateData.paymentProviderMeteredSubscriptionStatus =
        meteredSubscriptionState;
    }

    /*
     * The payment provider is the source of truth for the trial the new
     * subscriptions were created with, so its date wins over the one sent.
     * The column is left alone when there is no trial to record, rather than
     * stamping a project whose trial lapsed long ago with a fresh date.
     */
    const newTrialEndsAt: Date | undefined = result.trialEndsAt || endTrialAt;

    if (newTrialEndsAt) {
      updateData.trialEndsAt = newTrialEndsAt;
    }

    await this.updateOneById({
      id: project.id!,
      data: updateData,
      props: {
        isRoot: true,
      },
    });

    // The subscription's new status applies to the next request.
    this.forgetCurrentPlan(project.id!);

    this.alertOnSubscriptionsPendingCancellation({
      projectId: project.id!,
      subscriptionIds: result.subscriptionIdsPendingCancellation,
    });

    // send slack message on plan change.
    await this.sendSubscriptionChangeWebhookSlackNotification(projectId);
  }

  /*
   * Projects that are still served: monitors fetched and evaluated, heartbeat
   * and online sweeps run, SLOs evaluated, server-monitor reports accepted.
   *
   * The statuses come from SubscriptionStatusUtil.getActiveSubscriptionStatuses
   * rather than being listed here, so this query cannot disagree with
   * isSubscriptionActive again. It used to list only active and trialing,
   * which dropped a past_due project out of every monitoring path the moment
   * one autopay attempt failed - while Stripe was still retrying the invoice
   * and the dashboard still called the project active. past_due projects keep
   * being monitored; only a subscription Stripe has given up on (unpaid,
   * canceled, incomplete, incomplete_expired, expired, paused) stops it.
   *
   * NULL stays admitted: that is a project with no subscription at all
   * (self-hosted, or created before billing was enabled).
   *
   * A project a master admin blocked (Admin Dashboard > Projects) is not
   * served, whatever it pays: its monitors are not fetched or swept until it
   * is unblocked. Read from the row, so a block stops them at once. The
   * probes' own fetches are raw SQL and say the same
   * (MonitorProbeService.claimMonitorProbesForProbing, and the network
   * device and VMware claims).
   */
  public getActiveProjectStatusQuery(): Query<Model> {
    return {
      paymentProviderSubscriptionStatus: QueryHelper.equalToOrNull(
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ),
      paymentProviderMeteredSubscriptionStatus: QueryHelper.equalToOrNull(
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ),
      isBlocked: false,
    };
  }

  @CaptureSpan()
  public async getAllActiveProjects(params?: {
    select?: Select<Model>;
    props?: DatabaseCommonInteractionProps;
    skip?: PositiveNumber | number;
    limit?: PositiveNumber | number;
  }): Promise<Array<Model>> {
    const select: Select<Model> | undefined =
      params?.select || ({ _id: true } as Select<Model>);
    const props: DatabaseCommonInteractionProps = params?.props || {
      isRoot: true,
    };

    return await this.findAllBy({
      query: this.getActiveProjectStatusQuery(),
      select,
      props,
      skip: params?.skip,
      limit: params?.limit,
    });
  }

  @CaptureSpan()
  public async getProjectLinkInDashboard(projectId: ObjectID): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}`,
    );
  }

  @CaptureSpan()
  /*
   * Atomically deduct AI spend from the project's balance. A single
   * SET aiCurrentBalanceInUSDCents = aiCurrentBalanceInUSDCents - amount
   * so concurrent AI runs (many LLM calls per turn, several turns per
   * project) can't clobber each other's deductions the way a
   * read-then-write would. No-op for non-positive amounts.
   */
  @CaptureSpan()
  public async deductAiBalanceInUSDCents(data: {
    projectId: ObjectID;
    amountInUSDCents: number;
  }): Promise<void> {
    if (!data.amountInUSDCents || data.amountInUSDCents <= 0) {
      return;
    }

    await this.atomicDecrementColumnValueBy({
      id: data.projectId,
      columnName: "aiCurrentBalanceInUSDCents",
      value: data.amountInUSDCents,
    });
  }

  /*
   * Manually correct one of a project's prepaid balances. Master-admin only -
   * this hands out (or claws back) paid service without a payment, so the API
   * in front of it sits behind the master admin middleware.
   *
   * Add and Deduct go through a single atomic `col = col + delta` statement,
   * because SMS sends and AI runs are deducting from the same column
   * concurrently: a read-then-write here would silently swallow whichever
   * charge landed in between. Set is an absolute assignment and has no such
   * guarantee by construction - it is last-writer-wins, which is what "make it
   * read exactly this" means.
   *
   * The write is hookless. Project's update hooks only react to session
   * replay, SSO and billing-detail fields, so none of them have anything to do
   * for a balance change, and skipping them keeps the whole adjustment in one
   * statement.
   */
  @CaptureSpan()
  public async adjustBalance(data: {
    projectId: ObjectID;
    balanceType: ProjectBalanceType;
    adjustmentType: BalanceAdjustmentType;
    amountInUSDCents: number;
    reason: string;
    adjustedByUserId?: ObjectID | undefined;
  }): Promise<ProjectBalanceAdjustmentResult> {
    if (!IsBillingEnabled) {
      throw new BadDataException(
        ProjectBillingRefusals.balanceBillingNotEnabled,
      );
    }

    if (
      typeof data.amountInUSDCents !== "number" ||
      !Number.isFinite(data.amountInUSDCents)
    ) {
      throw new BadDataException(ProjectBillingRefusals.amountNotANumber);
    }

    /*
     * A fractional cent cannot be stored, and rounding it here would make the
     * balance disagree with the amount the audit log records.
     */
    if (!Number.isInteger(data.amountInUSDCents)) {
      throw new BadDataException(ProjectBillingRefusals.amountNotWholeCents);
    }

    if (data.amountInUSDCents < 0) {
      throw new BadDataException(ProjectBillingRefusals.amountNegative);
    }

    /*
     * Adding or deducting nothing is a no-op that would still write an audit
     * line. Setting to zero is a real instruction, so it is allowed.
     */
    if (
      data.adjustmentType !== BalanceAdjustmentType.Set &&
      data.amountInUSDCents === 0
    ) {
      throw new BadDataException(ProjectBillingRefusals.amountZero);
    }

    if (data.amountInUSDCents > MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS) {
      throw new BadDataException(
        getAdjustmentTooLargeMessage(MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS),
      );
    }

    const reason: string = (data.reason || "").trim();

    if (!reason) {
      throw new BadDataException(ProjectBillingRefusals.noReason);
    }

    const balanceColumnName: ProjectBalanceColumnName =
      ProjectService.getBalanceColumnName(data.balanceType);

    const project: Model | null = await this.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        [balanceColumnName]: true,
      } as Select<Model>,
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        getProjectGoneMessage(data.projectId.toString()),
      );
    }

    const previousBalanceInUSDCents: number = project[balanceColumnName] || 0;

    let newBalanceInUSDCents: number = previousBalanceInUSDCents;

    if (data.adjustmentType === BalanceAdjustmentType.Add) {
      newBalanceInUSDCents = previousBalanceInUSDCents + data.amountInUSDCents;
    }

    if (data.adjustmentType === BalanceAdjustmentType.Deduct) {
      newBalanceInUSDCents = previousBalanceInUSDCents - data.amountInUSDCents;

      /*
       * Usage is allowed to overdraw a balance (the charge is taken, the next
       * request is refused), but a manual deduction pushing a customer into
       * the red is a mistake every time - so refuse rather than reproduce a
       * typo as a negative balance the customer then has to pay off.
       */
      if (newBalanceInUSDCents < 0) {
        throw new BadDataException(
          getDeductMoreThanBalanceMessage({
            amountInUSDCents: data.amountInUSDCents,
            balanceInUSDCents: previousBalanceInUSDCents,
          }),
        );
      }
    }

    if (data.adjustmentType === BalanceAdjustmentType.Set) {
      newBalanceInUSDCents = data.amountInUSDCents;
    }

    /*
     * Topping a project back up has to clear the "we already told the owners"
     * latches, exactly as a paid recharge does. Leaving them set means the
     * next genuine low balance passes in silence, because the flags say the
     * owners were warned - about the shortfall this adjustment just fixed.
     */
    const set: QueryDeepPartialEntity<Model> =
      newBalanceInUSDCents > previousBalanceInUSDCents
        ? ProjectService.getBalanceNotificationFlagResets(data.balanceType)
        : {};

    if (data.adjustmentType === BalanceAdjustmentType.Set) {
      await this.atomicAddToColumnsByIdWithoutHooks({
        id: data.projectId,
        add: {},
        set: {
          ...set,
          [balanceColumnName]: newBalanceInUSDCents,
        } as QueryDeepPartialEntity<Model>,
      });
    } else {
      const delta: number =
        data.adjustmentType === BalanceAdjustmentType.Add
          ? data.amountInUSDCents
          : -data.amountInUSDCents;

      await this.atomicAddToColumnsByIdWithoutHooks({
        id: data.projectId,
        add: {
          [balanceColumnName]: delta,
        } as Partial<Record<keyof Model, number>>,
        set: set,
      });
    }

    /*
     * The audit trail for moving money. There is no generic admin-action
     * table, so the acting master admin and their stated reason go in the log
     * line - the same shape extendTrial uses.
     */
    logger.info(
      `${data.balanceType} balance for project ${data.projectId.toString()} adjusted (${
        data.adjustmentType
      } ${data.amountInUSDCents} cents) from ${previousBalanceInUSDCents} to ${newBalanceInUSDCents} cents by master admin ${
        data.adjustedByUserId?.toString() || "unknown"
      }. Reason: ${reason}`,
    );

    /*
     * The operator's Slack channel hears of it as it hears of a refill, in
     * the background: the balance has moved, and the answer to the admin
     * does not wait on Slack.
     */
    this.sendBalanceAdjustedSlackNotification({
      projectId: data.projectId,
      balanceType: data.balanceType,
      adjustmentType: data.adjustmentType,
      amountInUSDCents: data.amountInUSDCents,
      previousBalanceInUSDCents: previousBalanceInUSDCents,
      newBalanceInUSDCents: newBalanceInUSDCents,
      reason: reason,
      adjustedByUserId: data.adjustedByUserId,
    }).catch((err: Error) => {
      logger.error(
        `Error sending slack message for a balance adjustment: ${err}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    });

    return {
      previousBalanceInUSDCents: previousBalanceInUSDCents,
      newBalanceInUSDCents: newBalanceInUSDCents,
    };
  }

  /*
   * Tells the operator's Slack channel (NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION
   * _UPDATE, where refills of both balances go) that a master admin adjusted
   * a balance: by how much, from what to what, who and why
   * (OperatorSlackNotice). The project's name and the admin's are read for
   * it; one that cannot be read is left out, and the message still goes.
   */
  private async sendBalanceAdjustedSlackNotification(data: {
    projectId: ObjectID;
    balanceType: ProjectBalanceType;
    adjustmentType: BalanceAdjustmentType;
    amountInUSDCents: number;
    previousBalanceInUSDCents: number;
    newBalanceInUSDCents: number;
    reason: string;
    adjustedByUserId?: ObjectID | undefined;
  }): Promise<void> {
    if (!NotificationSlackWebhookOnSubscriptionUpdate) {
      return;
    }

    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
    } as LogAttributes;

    const project: Model | null = await this.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        name: true,
      },
      props: {
        isRoot: true,
      },
    }).catch((err: Error): null => {
      logger.error(
        `Could not read project ${data.projectId.toString()} for its balance adjustment's Slack message: ${err}`,
        logAttributes,
      );
      return null;
    });

    const adjustedByUser: User | null = data.adjustedByUserId
      ? await UserService.findOneById({
          id: data.adjustedByUserId,
          select: {
            _id: true,
            name: true,
            email: true,
          },
          props: {
            isRoot: true,
          },
        }).catch((err: Error): null => {
          logger.error(
            `Could not read the master admin who adjusted project ${data.projectId.toString()}'s balance, for its Slack message: ${err}`,
            logAttributes,
          );
          return null;
        })
      : null;

    await OperatorSlackNotice.post({
      webhookUrl: NotificationSlackWebhookOnSubscriptionUpdate,
      text: OperatorSlackNotice.getBalanceAdjustedText({
        balance: data.balanceType,
        projectId: data.projectId,
        project: project,
        adjustmentType: data.adjustmentType,
        amountInUSDCents: data.amountInUSDCents,
        previousBalanceInUSDCents: data.previousBalanceInUSDCents,
        newBalanceInUSDCents: data.newBalanceInUSDCents,
        reason: data.reason,
        adjustedByUserId: data.adjustedByUserId,
        adjustedByUser: adjustedByUser,
      }),
      about: `${OperatorSlackNotice.getBalanceLogName(data.balanceType)} adjustment`,
      projectId: data.projectId,
    });
  }

  private static getBalanceColumnName(
    balanceType: ProjectBalanceType,
  ): ProjectBalanceColumnName {
    if (balanceType === ProjectBalanceType.SmsOrCall) {
      return "smsOrCallCurrentBalanceInUSDCents";
    }

    if (balanceType === ProjectBalanceType.AI) {
      return "aiCurrentBalanceInUSDCents";
    }

    throw new BadDataException(
      getUnknownBalanceTypeMessage({
        balanceType: String(balanceType),
        balanceTypes: Object.values(ProjectBalanceType),
      }),
    );
  }

  /*
   * The "owners have been notified" latches that belong to each balance. They
   * are reset whenever that balance goes up, which is what the paid recharge
   * paths in NotificationService and AIBillingService do too.
   */
  private static getBalanceNotificationFlagResets(
    balanceType: ProjectBalanceType,
  ): QueryDeepPartialEntity<Model> {
    if (balanceType === ProjectBalanceType.SmsOrCall) {
      return {
        lowCallAndSMSBalanceNotificationSentToOwners: false,
        failedCallAndSMSBalanceChargeNotificationSentToOwners: false,
        notEnabledSmsOrCallNotificationSentToOwners: false,
      };
    }

    if (balanceType === ProjectBalanceType.AI) {
      return {
        lowAiBalanceNotificationSentToOwners: false,
        failedAiBalanceChargeNotificationSentToOwners: false,
        notEnabledAiNotificationSentToOwners: false,
      };
    }

    throw new BadDataException(
      getUnknownBalanceTypeMessage({
        balanceType: String(balanceType),
        balanceTypes: Object.values(ProjectBalanceType),
      }),
    );
  }

  /*
   * The next number of a kind, taken for a record being created
   * (Utils/Project/NextNumber): the kind's counter moves to the one after the
   * highest number given out - or to where the project chose its numbers to
   * start, when that is higher - and the number it moved to is the record's.
   *
   * One statement does it all, and Postgres runs the statements that change
   * a row one at a time: records created at the same moment each get a
   * number of their own, every number is higher than any given out before
   * it, and a start changed meanwhile is wholly before or wholly after each
   * one. So no lock is needed (the counters used to be read back under one,
   * in a second statement), and Valkey being down no longer stops a record
   * from being numbered. The prefix is read in the same statement, as it
   * stands when the number is taken.
   */
  private async takeNextNumber(
    projectId: ObjectID,
    kind: NumberedRecordKind,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    const info: NumberedRecordKindInfo = NextNumberUtil.getKindInfo(kind);
    const repository: Repository<Model> = this.getRepository();
    const metadata: EntityMetadata = repository.metadata;

    // Identifiers from the entity's own metadata, never from a caller.
    const quoted: (propertyName: string) => string = (
      propertyName: string,
    ): string => {
      const column: ColumnMetadata | undefined =
        metadata.findColumnWithPropertyName(propertyName);

      if (!column) {
        throw new BadDataException(
          `Projects have no ${propertyName} column, so no number was taken. Report this to OneUptime: it is a fault in OneUptime, not in your project.`,
        );
      }

      return `"${column.databaseName}"`;
    };

    const counter: string = quoted(info.counterColumn);
    const startsAt: string = quoted(info.startsAtColumn);
    const prefix: string = quoted(info.prefixColumn);
    const primaryColumnName: string =
      metadata.primaryColumns[0]?.databaseName || "_id";

    const result: unknown = await repository.manager.query(
      `UPDATE "${metadata.tableName}" SET ${counter} = GREATEST(${counter} + 1, COALESCE(${startsAt}, 0)) WHERE "${primaryColumnName}" = $1 RETURNING ${counter} AS "counter", ${prefix} AS "prefix"`,
      [projectId.toString()],
    );

    /*
     * TypeORM's Postgres driver returns `[rows, affectedCount]` for an
     * UPDATE and a bare row array for everything else, so both shapes are
     * unwrapped rather than one being assumed.
     */
    const rows: Array<unknown> = Array.isArray(result)
      ? Array.isArray(result[0])
        ? (result[0] as Array<unknown>)
        : (result as Array<unknown>)
      : [];

    const row: unknown = rows[0];

    const number: number | null =
      row && typeof row === "object"
        ? NextNumberUtil.toStoredNumber(
            (row as Record<string, unknown>)["counter"],
          )
        : null;

    if (number === null) {
      throw new BadDataException(
        `OneUptime could not read the next number (${info.counterColumn}) of project ${projectId.toString()}, so none was taken. Try again.`,
      );
    }

    const prefixValue: unknown = (row as Record<string, unknown>)["prefix"];

    return {
      counter: number,
      prefix:
        typeof prefixValue === "string" && prefixValue
          ? prefixValue
          : undefined,
    };
  }

  @CaptureSpan()
  public async incrementAndGetIncidentCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(projectId, NumberedRecordKind.Incident);
  }

  @CaptureSpan()
  public async incrementAndGetAlertCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(projectId, NumberedRecordKind.Alert);
  }

  @CaptureSpan()
  public async incrementAndGetScheduledMaintenanceCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(
      projectId,
      NumberedRecordKind.ScheduledMaintenance,
    );
  }

  @CaptureSpan()
  public async incrementAndGetIncidentEpisodeCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(
      projectId,
      NumberedRecordKind.IncidentEpisode,
    );
  }

  @CaptureSpan()
  public async incrementAndGetAlertEpisodeCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(
      projectId,
      NumberedRecordKind.AlertEpisode,
    );
  }

  /*
   * Where each kind of number stands in a project: its prefix, the highest
   * number given out so far, the number the next record gets and the start
   * the project chose (Utils/Project/NextNumber). Read as OneUptime: the
   * counters are no caller's to read through the model API, so the route
   * that answers with this (ProjectAPI, /project/:id/numbering) checks its
   * caller first.
   */
  @CaptureSpan()
  public async getNumbering(
    projectId: ObjectID,
  ): Promise<Array<RecordNumbering>> {
    const select: Record<string, boolean> = { _id: true };

    for (const info of NUMBERED_RECORD_KINDS) {
      select[info.counterColumn] = true;
      select[info.startsAtColumn] = true;
      select[info.prefixColumn] = true;
    }

    const project: Model | null = await this.findOneById({
      id: projectId,
      select: select as Select<Model>,
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    const row: Record<string, unknown> = project as unknown as Record<
      string,
      unknown
    >;

    return NUMBERED_RECORD_KINDS.map(
      (info: NumberedRecordKindInfo): RecordNumbering => {
        const highestNumber: number =
          NextNumberUtil.toStoredNumber(row[info.counterColumn]) || 0;
        const numbersStartAt: number | null = NextNumberUtil.toStoredNumber(
          row[info.startsAtColumn],
        );
        const prefix: unknown = row[info.prefixColumn];

        return {
          kind: info.kind,
          prefix: typeof prefix === "string" && prefix ? prefix : null,
          highestNumber: highestNumber,
          nextNumber: NextNumberUtil.getNextNumber({
            highestNumber: highestNumber,
            numbersStartAt: numbersStartAt,
          }),
          numbersStartAt: numbersStartAt,
        };
      },
    );
  }

  /*
   * The next security case number for a project, with the prefix it is
   * written with (securityCaseNumberPrefix, CASE- unless the project chose
   * another): taken as every other kind's is, in one statement, from where
   * the project chose its numbers to start when that is higher.
   */
  @CaptureSpan()
  public async incrementAndGetSecurityCaseCounter(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await this.takeNextNumber(
      projectId,
      NumberedRecordKind.SecurityCase,
    );
  }

  /*
   * Allocate the next AI task number for a project. Unlike the counters
   * above there is no companion prefix column — AI task numbers are not
   * user-customizable, so the caller renders a plain "#N".
   */
  @CaptureSpan()
  public async incrementAndGetAIRunCounter(
    projectId: ObjectID,
  ): Promise<number> {
    const mutex: SemaphoreMutex = await Semaphore.lock({
      key: projectId.toString(),
      namespace: "ProjectService.aiRunCounter",
    });

    try {
      await this.atomicIncrementColumnValueByOne({
        id: projectId,
        columnName: "aiRunCounter",
      });

      const project: Model | null = await this.findOneById({
        id: projectId,
        select: {
          aiRunCounter: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!project || project.aiRunCounter === undefined) {
        throw new BadDataException(
          `OneUptime could not read how many AI runs project ${projectId.toString()} has had, so this run was not numbered. Try again.`,
        );
      }

      return project.aiRunCounter;
    } finally {
      await Semaphore.release(mutex);
    }
  }

  @CaptureSpan()
  public async isSMSNotificationsEnabled(
    projectId: ObjectID,
  ): Promise<boolean> {
    const project: Model | null = await this.findOneById({
      id: projectId,
      select: {
        enableSmsNotifications: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(getProjectGoneMessage(projectId.toString()));
    }

    return Boolean(project.enableSmsNotifications);
  }
}
export default new ProjectService();
