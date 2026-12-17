import DatabaseService from "./DatabaseService";
import ProjectMiddleware from "../Middleware/ProjectAuthorization";
import { StatementContext } from "../Utils/Database/StatementOutcome";
import Model from "../../Models/DatabaseModels/GlobalConfig";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import UserSessionService from "./UserSessionService";
import OnCallReadinessService from "./OnCallReadinessService";
import logger from "../Utils/Logger";
import {
  getSessionLengthSettingProblem,
  SESSION_LENGTH_SETTING_COLUMNS,
  SessionLengthSettingColumn,
  SessionLengths,
} from "../../Types/UserSession/SessionLength";
import ObjectID from "../../Types/ObjectID";
import { OnCreate, OnFind, OnUpdate } from "../Types/Database/Hooks";
import FindBy from "../Types/Database/FindBy";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import BadDataException from "../../Types/Exception/BadDataException";
import AmazonSesAuthenticationType, {
  isAmazonSesAuthenticationType,
} from "../../Types/Email/AmazonSesAuthenticationType";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import TelegramVerificationToken from "../Utils/TelegramVerificationToken";
import GlobalCache from "../Infrastructure/GlobalCache";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../Utils/Realtime/RealtimeAccessChanges";
import { clearGlobalSsoAuthorizationCaches } from "../Utils/GlobalSsoAuthorization";
import SsoRequirementChanges from "../Utils/SsoRequirementChanges";
import Exception from "../../Types/Exception/Exception";
import TwilioPhoneNumbers from "../../Types/CallAndSMS/TwilioPhoneNumbers";
import TwilioConfigUses from "../../Types/CallAndSMS/TwilioConfigUse";
import {
  getCallVoiceError,
  toStoredCallVoice,
} from "../../Types/Call/CallVoice";
import ProjectCallVoice, {
  PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE,
} from "../../Types/Call/ProjectCallVoice";
import { IsBillingEnabled } from "../EnvironmentConfig";
import TwilioConfigWrite, {
  TwilioUseAndNumbers,
} from "../../Types/CallAndSMS/TwilioConfigWrite";
import { GLOBAL_TWILIO_CONFIG_USE_SELECT } from "../Utils/TwilioConfigSelect";
import {
  getLetProjectsChooseCallVoice,
  getServerTwilioCallVoice,
  getServerTwilioEnvironment,
  getServerTwilioProjectCallVoices,
} from "../Utils/ServerTwilioConfig";
import {
  SERVER_TWILIO_CALL_VOICE_SET_BY_ENVIRONMENT_MESSAGE,
  SERVER_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE_SET_BY_ENVIRONMENT_MESSAGE,
  SERVER_TWILIO_SET_BY_ENVIRONMENT_MESSAGE,
  ServerTwilioProjectCallVoicesReading,
} from "../../Types/CallAndSMS/ServerTwilioEnvironment";
import { getServerEmailEnvironment } from "../Utils/ServerEmailSettings";
import {
  SERVER_EMAIL_COLUMNS,
  SERVER_EMAIL_SET_BY_ENVIRONMENT_MESSAGE,
} from "../../Types/Email/ServerEmailEnvironment";
import CallAndSmsProviders, {
  CALL_AND_SMS_GATEWAY_URL_TITLE,
  DEFAULT_CALL_AND_SMS_PROVIDER,
} from "../../Types/CallAndSMS/CallAndSmsProvider";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "../../Types/CallAndSMS/CallAndSmsProviderType";
import {
  extractProviderOutboundUrls,
  extractProviderTcpTargets,
  ProviderTcpTarget,
  validateProviderConfiguration,
} from "../../Types/CallAndSMS/CallAndSmsProviderConfig";
import {
  extractProviderBucket,
  mergeKeyedProviderConfig,
  mergeKeyedProviderSecrets,
  stringifyProviderSecretsJSON,
} from "../../Types/CallAndSMS/ProviderSecretMerge";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import SSRFProtection from "../Utils/SSRFProtection";
import URL from "../../Types/API/URL";
import TelemetryIngestionBudgetSettings from "../Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestionBudgetValidation, {
  isTelemetryIngestionBudgetInstanceSettingTouched,
} from "../Utils/Telemetry/TelemetryIngestionBudgetValidation";
import TelemetryRetentionLimits, {
  isTelemetryRetentionServerLimitTouched,
} from "../Utils/Telemetry/TelemetryRetentionLimits";
import {
  GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN,
  GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN,
  getTelemetryRetentionDefaultProblem,
  getTelemetryRetentionLimitProblem,
  normalizeTelemetryRetentionLimitValue,
  readTelemetryRetentionLimitDays,
} from "../../Types/Telemetry/TelemetryRetentionLimits";
import ServerChannelSetup from "../Utils/ServerSending/ServerChannelSetup";
import ServerSendingStatusUtil, {
  ServerSendingHealth,
  ServerSendingHealthChannel,
} from "../../Types/ServerSending/ServerSendingStatus";
import { JSONObject } from "../../Types/JSON";
import PartialEntity from "../../Types/Database/PartialEntity";
import {
  KEEP_EVERY_RESOLVED_RECORD,
  ResolvedRecordKind,
  getResolvedRecordRetentionDefaultProblem,
  getResolvedRecordRetentionMaximumProblem,
  readResolvedRecordRetentionDefaultInDays,
  readResolvedRecordRetentionMaximumInDays,
  toResolvedRecordRetentionServerValue,
} from "../../Types/Retention/ResolvedRecordRetention";
import {
  LOG_RETENTION_POLICIES,
  RetentionLengthChoices,
  getLogRetentionProblem,
  toLogRetentionServerValue,
} from "../../Types/Retention/LogRetention";
import { FULL_CHECK_RETENTION } from "../../Types/Retention/StoredCheckRetention";
import { MONITOR_STATUS_HISTORY_RETENTION } from "../../Types/Retention/MonitorStatusHistoryRetention";
import HashedString from "../../Types/HashedString";
import { MasterApiKeyState } from "../../Types/MasterApiKey/MasterApiKeyAnswer";
import MasterApiKey from "../Utils/MasterApiKey";
import UserService from "./UserService";
import User from "../../Models/DatabaseModels/User";
import OneUptimeDate from "../../Types/Date";
import crypto from "crypto";
import Reauthentication from "../Utils/Reauthentication/Reauthentication";
import { ReauthenticationPurpose } from "../../Types/Accounts/Reauthentication";
import MasterAdminTwoFactorRequirement from "../Utils/MasterAdminTwoFactorRequirement";
import { ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE } from "../../Types/UserNotification/AdminPhoneVerificationPolicy";
import NotificationGlobalConfigCacheGeneration, {
  isNotificationGlobalConfigTouched,
} from "../Utils/Notification/NotificationGlobalConfigCacheGeneration";
import InstanceChangeRecorder from "../Utils/InstanceHealth/InstanceChangeRecorder";
import Select from "../Types/Database/Select";

// The server's two limits for each kind of resolved record (issue #6941).
export interface ResolvedRecordRetentionLimitColumns {
  kind: ResolvedRecordKind;
  maximumColumn: "maxIncidentRetentionInDays" | "maxAlertRetentionInDays";
  defaultColumn:
    | "defaultIncidentRetentionInDays"
    | "defaultAlertRetentionInDays";
}

export const RESOLVED_RECORD_RETENTION_LIMIT_COLUMNS: ReadonlyArray<ResolvedRecordRetentionLimitColumns> =
  [
    {
      kind: ResolvedRecordKind.Incident,
      maximumColumn: "maxIncidentRetentionInDays",
      defaultColumn: "defaultIncidentRetentionInDays",
    },
    {
      kind: ResolvedRecordKind.Alert,
      maximumColumn: "maxAlertRetentionInDays",
      defaultColumn: "defaultAlertRetentionInDays",
    },
  ];

/*
 * How long a server keeps whether push notifications are turned off before
 * it reads the switch again: the push sender asks for every push. A write
 * drops this server's copy at once; another server's runs out within this.
 */
export const PUSH_NOTIFICATIONS_TURNED_OFF_CACHE_TTL_MS: number = 10_000;

/*
 * How long a server keeps whether sign-in links are turned off before it
 * reads the switch again. A write drops this server's copy at once; another
 * server's runs out within this, and a link is refused once it does.
 */
export const MAGIC_LINK_LOGIN_TURNED_OFF_CACHE_TTL_MS: number = 10_000;

/*
 * A gateway's signing secret: 32 random bytes as 64 hex digits, as a custom
 * channel's is (CustomNotificationChannelService.generateSecret).
 */
const CALL_AND_SMS_GATEWAY_SECRET_BYTES: number = 32;

// The gateway's columns, stored or a write's.
interface CallAndSmsGatewayColumns {
  callAndSmsProvider?: unknown;
  callAndSmsGatewayUrl?: unknown;
  callAndSmsGatewaySecret?: unknown;
}

// The columns of the server's Twilio account - stored, or a write's - its numbers' check reads.
interface TwilioAccountColumns {
  twilioUsedFor?: unknown;
  twilioAccountSID?: unknown;
  twilioPrimaryPhoneNumber?: unknown;
  twilioSmsPhoneNumbers?: unknown;
}

// The server account's use and numbers, as TwilioConfigWrite reads them.
const twilioUseAndNumbersOf: (
  config: TwilioAccountColumns,
) => TwilioUseAndNumbers = (
  config: TwilioAccountColumns,
): TwilioUseAndNumbers => {
  return {
    use: config.twilioUsedFor,
    primaryPhoneNumber: config.twilioPrimaryPhoneNumber,
    smsPhoneNumbers: config.twilioSmsPhoneNumbers,
  };
};

/*
 * The columns of the server's own Twilio account (Admin Dashboard >
 * Settings > Call and SMS): the ones the GLOBAL_TWILIO_ environment
 * variables stand in for once they are set (Types/CallAndSMS/
 * ServerTwilioEnvironment), when nobody but OneUptime itself may write them
 * (assertTwilioAccountNotSetByEnvironment).
 */
export const SERVER_TWILIO_ACCOUNT_COLUMNS: ReadonlyArray<keyof Model> = [
  "twilioAccountSID",
  "twilioAuthToken",
  "twilioUsedFor",
  "twilioPrimaryPhoneNumber",
  "twilioSecondaryPhoneNumbers",
  "twilioSmsPhoneNumbers",
];

/*
 * The columns that hold this installation's license state and identity. They
 * are written only by OneUptime itself - the license client (activation,
 * refresh, the daily usage report), the first-boot stamp of the Enterprise
 * Edition and the data migrations - and every one of those writes runs with
 * isRoot. A master admin reaches GlobalConfig through the generic CRUD API
 * too, and master admins bypass the (empty) column ACLs, so without this list
 * one PUT could forge a license expiry, raise the seat limit, restart the
 * unlicensed trial or swap the instance id an instance-bound license
 * is checked against.
 *
 * enterpriseLicenseNotificationEmail and enterpriseLicenseExpiryReminderDays
 * are deliberately NOT here: they are settings the oneuptime.com admin edits
 * from the Admin Dashboard.
 */
export const ROOT_ONLY_LICENSE_COLUMNS: ReadonlyArray<keyof Model> = [
  "instanceId",
  "enterpriseCompanyName",
  "enterpriseLicenseKey",
  "enterpriseLicenseExpiresAt",
  "enterpriseLicenseToken",
  "enterpriseLicenseIsEvaluation",
  "enterpriseLicenseUserLimit",
  "enterpriseLicenseCurrentUserCount",
  "enterpriseLicenseUserCountUpdatedAt",
  "enterpriseLicenseInstances",
  "enterpriseEditionFirstSeenAt",
  /*
   * A self-hosted installation billed through a cloud marketplace is
   * licensed by the marketplace's answers recorded here (verifiedAt): a
   * forged one would license the installation for free.
   */
  "enterpriseMarketplaceBilling",
];

/*
 * The installation's branding (GlobalConfig.branding*). The enterprise module
 * writes and reads them, as root, behind its own checks of whether this
 * installation may change its branding at all; the generic API neither
 * writes them (assertBrandingColumnsWrittenByRootOnly) nor reads them back
 * (onBeforeFind drops them), so a value stored while it was allowed is never
 * served once it is not.
 */
export const ROOT_ONLY_BRANDING_COLUMNS: ReadonlyArray<keyof Model> = [
  "brandingProductName",
  "brandingWebsiteUrl",
  "brandingLogo",
  "brandingDarkLogo",
  "brandingFavicon",
  "brandingUpdatedAt",
];

/*
 * What the daily update check (Workers/Jobs/InstanceUpdate) found: the
 * latest release, the published security advisories, when GitHub last
 * answered and which advisories the owners were emailed about. Written by
 * the worker only (isRoot). A master admin reaches GlobalConfig through the
 * generic CRUD API too, and master admins bypass the (empty) column ACLs:
 * without this list one PUT could empty the advisory list - hiding the
 * security notice from every other master admin - or mark advisories as
 * emailed that nobody was told about. Reading them is not restricted: the
 * Enterprise licenses page reads the latest release.
 */
export const ROOT_ONLY_UPDATE_CHECK_COLUMNS: ReadonlyArray<keyof Model> = [
  "latestReleaseVersion",
  "latestReleasePublishedAt",
  "latestReleaseCheckedAt",
  "latestReleaseChannel",
  "newerReleases",
  "securityAdvisories",
  "securityAdvisoriesCheckedAt",
  "securityAdvisoriesEmailed",
  "updateCheckLastAttemptAt",
  "updateCheckLastFailure",
];

/*
 * The version the database is migrated to (Utils/Database/
 * MigratedVersion), written as the data migrations finish. The migrate Job
 * compares the next upgrade with it: through the CRUD API a master admin
 * could let an upgrade skip major versions, or refuse one that skips none.
 */
export const ROOT_ONLY_MIGRATED_VERSION_COLUMNS: ReadonlyArray<keyof Model> = [
  "lastMigratedVersion",
];

/*
 * What the server remembers of its own last sends (Types/ServerSending/
 * ServerSendingStatus): written by the senders and by this service when a
 * channel's settings are saved, all as OneUptime itself (isRoot). Master
 * admins bypass the (empty) column ACLs, so without this a PUT through the
 * CRUD API could say email works on a server that has never sent one - and
 * take the banner away that says it does not.
 */
export const ROOT_ONLY_SENDING_HEALTH_COLUMNS: ReadonlyArray<keyof Model> = [
  "serverSendingHealth",
];

/*
 * What admins chose on the server's setup checklist (Types/ServerSetup/
 * ServerSetupChecklist), written only through the checklist's own routes,
 * which record who chose and when. Through the CRUD API a master admin
 * could write a choice in someone else's name, or a check the catalogue
 * does not let anyone skip.
 */
export const ROOT_ONLY_SERVER_SETUP_COLUMNS: ReadonlyArray<keyof Model> = [
  "serverSetupChoices",
];

/*
 * The last run of `npm run backup` (Types/Backup/BackupScriptRun, #7026),
 * written only from the route the script calls with the server's cluster
 * key (POST /api/admin/health/backup-run). Through the CRUD API a master
 * admin's session - or one stolen from them - could say the server was
 * backed up last night when it was not.
 */
export const ROOT_ONLY_BACKUP_SCRIPT_COLUMNS: ReadonlyArray<keyof Model> = [
  "backupScriptLastRun",
];

/*
 * What the scheduled doctor last reported from the host and the cluster
 * (Types/InstallationHealth/HostChecks, #12820), written only from the
 * route the doctors call with the server's cluster key (POST
 * /api/admin/health/host-checks). Through the CRUD API a master admin's
 * session - or one stolen from them - could clear what the cluster said
 * of a pod that keeps crashing, or say all is well where it is not.
 */
export const ROOT_ONLY_HOST_CHECKS_COLUMNS: ReadonlyArray<keyof Model> = [
  "hostChecks",
];

/*
 * What the server-alerts job last told the master admins (#6879, Types/
 * ServerSending/ServerAlerts), written by that job only. Through the CRUD
 * API a master admin could mark the server's email as told failing when
 * nobody was told, and keep the alert from going out.
 */
export const ROOT_ONLY_SERVER_ALERT_COLUMNS: ReadonlyArray<keyof Model> = [
  "serverAlertState",
];

/*
 * Where those alerts go beside the master admins (#12789, Types/
 * ServerSending/ServerAlertDestinations), written by the Outage
 * Notifications card's routes as OneUptime itself, once they checked each
 * destination: through the CRUD API a master admin's session could point
 * the server's alerts, and the keys they carry, at any address unchecked.
 */
export const ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS: ReadonlyArray<
  keyof Model
> = ["serverAlertDestinations"];

/*
 * What the server remembers of its Slack and Microsoft Teams apps (#12944,
 * Types/Workspace/WorkspaceAppHealth): written as Slack's requests are
 * verified, as the Teams bot signs in and by the daily check, all as
 * OneUptime itself (WorkspaceAppHealthStatus). Through the CRUD API a master
 * admin could say an expired client secret works, and take away the finding
 * that says it does not.
 */
export const ROOT_ONLY_WORKSPACE_APP_HEALTH_COLUMNS: ReadonlyArray<
  keyof Model
> = ["slackAppHealth", "microsoftTeamsAppHealth"];

/*
 * The products switched off for every project (Types/Product/
 * ServerProducts), written only through Admin Dashboard > Settings >
 * Products' own route (ServerProducts), which keeps the list to products a
 * server may switch off and records who changed it. Through the CRUD API a
 * master admin could switch off Project Settings, or change it in someone
 * else's name.
 */
export const ROOT_ONLY_SERVER_PRODUCTS_COLUMNS: ReadonlyArray<keyof Model> = [
  "serverProducts",
];

/*
 * Where the server sends its people for help (Types/HelpAndSupport/
 * HelpAndSupport, #10864-#10866). The enterprise module writes and reads it
 * as root behind its own checks (ee/Server/HelpAndSupport), accepting only
 * https, http and mailto links, valid addresses and plain text. The generic
 * CRUD API neither writes it (assertHelpAndSupportWrittenByRootOnly) nor
 * reads it back (onBeforeFind drops it), so a master admin cannot bypass
 * validation or edition checks through the CRUD API.
 */
export const ROOT_ONLY_HELP_AND_SUPPORT_COLUMNS: ReadonlyArray<keyof Model> = [
  "helpAndSupport",
];

// What a write of the help and support settings through the API is told.
export const HELP_AND_SUPPORT_WRITTEN_HERE_MESSAGE: string =
  "Where this server sends people for help is changed on Admin Dashboard > Settings > Help and Support, which checks every link and address, and cannot be written here.";

/*
 * Whether this OneUptime sends its own telemetry to a project of its own
 * (Types/SelfMonitoring/SelfMonitoring, #12833), written only through Admin
 * Dashboard > Settings > Monitor This OneUptime's own route
 * (SelfMonitoringSetup), which makes the project, its ingestion key,
 * dashboard and monitors, and records who turned it on or off. Through the
 * CRUD API a master admin could have every OneUptime service send to
 * another project's key, or say someone else turned it on.
 */
export const ROOT_ONLY_SELF_MONITORING_COLUMNS: ReadonlyArray<keyof Model> = [
  "selfMonitoring",
];

// What a write of the self-monitoring settings through the API is told.
export const SELF_MONITORING_WRITTEN_HERE_MESSAGE: string =
  "Whether this OneUptime monitors itself is changed on Admin Dashboard > Settings > Monitor This OneUptime, which sets up its project, and cannot be written here.";

/*
 * The server's master API key (#7901): the SHA-256 of the key, never the
 * key itself (Utils/MasterApiKey), and which key it is (#8903): when it was
 * made, by whom, and its hint, its last four characters. They are made only
 * by createMasterApiKey, as OneUptime itself, on Admin Dashboard >
 * Settings > API Key, which shows the new key once. The generic API neither
 * writes them (assertMasterApiKeyWrittenByRootOnly) - through it a master
 * admin, or the master API key itself, could set a key of their own
 * choosing, stored as it was sent, or say a key was made by someone else -
 * nor reads them back (onBeforeFind drops them): not even the hash leaves
 * the server. The page reads whether there is one, and which
 * (getMasterApiKeyState).
 */
export const ROOT_ONLY_MASTER_API_KEY_COLUMNS: ReadonlyArray<keyof Model> = [
  "masterApiKey",
  "masterApiKeyCreatedAt",
  "masterApiKeyCreatedByUserId",
  "masterApiKeyHint",
];

// What a write of the master API key through the API is told.
export const MASTER_API_KEY_WRITTEN_HERE_MESSAGE: string =
  "The master API key cannot be set through the API. Create or reset it on Admin Dashboard > Settings > API Key, which shows the new key once.";

// A SHA-256 digest, as HashedString writes it: 64 lower-case hex digits.
const SHA_256_HEX_DIGEST: RegExp = /^[0-9a-f]{64}$/;

const TELEGRAM_WEBHOOK_SECRET_CACHE_NAMESPACE: string =
  "global-config-security";
const TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY: string =
  "telegram-webhook-secret-generation";
const TELEGRAM_WEBHOOK_SECRET_INITIAL_GENERATION: string = "initial";
const TELEGRAM_WEBHOOK_SECRET_MISSING_VALUE: string = "__not_configured__";
const TELEGRAM_WEBHOOK_SECRET_CACHE_TTL_SECONDS: number = 5;

/*
 * How long a rotated generation is kept. It only has to outlive what was
 * cached under the generation before it - TELEGRAM_WEBHOOK_SECRET_CACHE_TTL_SECONDS
 * - and a database read begun before the rotation. Once it runs out the
 * generation reads as the initial one again, whose value ran out long
 * before, so the next request reads the secret from the database. A day,
 * not the 30 days a write that named no expiry got (#12180).
 */
const TELEGRAM_WEBHOOK_SECRET_GENERATION_TTL_SECONDS: number =
  OneUptimeDate.getSecondsInDays(1);

interface TelegramWebhookSecretTokenLoadResult {
  value: string | undefined;
  isCurrentGeneration: boolean;
}

interface TelegramWebhookSecretTokenLoad {
  generation: string;
  promise: Promise<TelegramWebhookSecretTokenLoadResult>;
}

export class Service extends DatabaseService<Model> {
  /*
   * Caches the instance-wide "Require SSO to Sign In" flag. This is read on the
   * authenticated request path (per project), so it must not hit Postgres every
   * time. Refreshed at most once per 60s and invalidated on update below.
   */
  private requireSsoForLoginCache: InMemoryTTLCache<boolean> =
    new InMemoryTTLCache(10_000);
  /*
   * The one read of the server's Require SSO to Sign In in flight, if any:
   * when the minute runs out - or the rule is forgotten, and every page's
   * live updates are asked again at once - every request that asks shares
   * it, rather than each reading the row. A read is kept only while it is
   * still the current one: forgetting the rule clears the slot, so a read
   * that was on the wire when the rule changed answers its own callers but
   * never puts the old rule back for the minute.
   */
  private requireSsoForLoginLookup: Promise<boolean> | null = null;
  /*
   * The public Telegram webhook is hit without a OneUptime session. The value
   * cache lives in Redis so every app replica observes the same generation.
   * Only the in-flight promise is process-local: it collapses a cache-miss
   * burst to one Postgres read per replica without retaining a retired secret.
   */
  private telegramWebhookSecretTokenLoad:
    | TelegramWebhookSecretTokenLoad
    | undefined = undefined;
  /*
   * This server's copy of whether push notifications are turned off for the
   * whole server (GlobalConfig.disablePushNotifications), for
   * PUSH_NOTIFICATIONS_TURNED_OFF_CACHE_TTL_MS, dropped when it is written.
   */
  private pushNotificationsTurnedOffCache: InMemoryTTLCache<boolean> =
    new InMemoryTTLCache(1);
  /*
   * Moves on each time the copy is dropped, so a read that was on the wire
   * when the switch was written answers its own caller but never puts the
   * old value back for the next 10 seconds.
   */
  private pushNotificationsTurnedOffGeneration: number = 0;
  /*
   * This server's copy of whether sign-in links are turned off
   * (GlobalConfig.disableMagicLinkLogin), for
   * MAGIC_LINK_LOGIN_TURNED_OFF_CACHE_TTL_MS, dropped when it is written. The
   * sign-in page asks on every visit (GET /identity/sign-in-methods).
   */
  private magicLinkLoginTurnedOffCache: InMemoryTTLCache<boolean> =
    new InMemoryTTLCache(1);
  // As pushNotificationsTurnedOffGeneration, for sign-in links.
  private magicLinkLoginTurnedOffGeneration: number = 0;
  /*
   * This server's copy of whether unverified admin-added phone numbers may
   * receive SMS/call alerts on a self-hosted install
   * (GlobalConfig.allowUnverifiedAdminPhoneNotifications). Dropped on update.
   */
  private unverifiedAdminPhoneNotificationsCache: InMemoryTTLCache<boolean> =
    new InMemoryTTLCache(1);
  private unverifiedAdminPhoneNotificationsGeneration: number = 0;

  public constructor() {
    super(Model);
  }

  /*
   * Whether a master admin has turned sign-in links off for the whole server
   * (Types/Accounts/MagicLink). Throws when it cannot be read, and keeps
   * nothing: asking for a link and signing in with one are refused rather
   * than take a failed read for "on".
   */
  @CaptureSpan()
  public async getMagicLinkLoginTurnedOff(): Promise<boolean> {
    const key: string = "global";
    const cached: boolean | undefined =
      this.magicLinkLoginTurnedOffCache.get(key);

    if (cached !== undefined) {
      return cached;
    }

    const generation: number = this.magicLinkLoginTurnedOffGeneration;

    const config: Model | null = await this.findOneBy({
      query: {},
      select: { disableMagicLinkLogin: true },
      props: { isRoot: true },
    });

    const value: boolean = Boolean(config?.disableMagicLinkLogin);

    // Kept only while no write dropped the copy during the read.
    if (generation === this.magicLinkLoginTurnedOffGeneration) {
      this.magicLinkLoginTurnedOffCache.set(
        key,
        value,
        MAGIC_LINK_LOGIN_TURNED_OFF_CACHE_TTL_MS,
      );
    }

    return value;
  }

  // Drops this server's copy of the sign-in links switch.
  public forgetMagicLinkLoginTurnedOff(): void {
    this.magicLinkLoginTurnedOffGeneration++;
    this.magicLinkLoginTurnedOffCache.clear();
  }

  /*
   * Whether a master admin has made two-factor authentication a condition
   * of signing in as a master admin (GlobalConfig.
   * requireTwoFactorAuthForMasterAdmins, Types/Accounts/
   * MasterAdminTwoFactorRequirement). Read afresh on every ask, with nothing
   * kept: it is asked only of a master admin's sign-in, or confirmation,
   * whose own two-factor authentication is off, and turned on it holds on
   * every server at once. Throws when it cannot be read: such a sign-in is
   * refused rather than take a failed read for "not required".
   */
  @CaptureSpan()
  public async getRequireTwoFactorAuthForMasterAdmins(): Promise<boolean> {
    const config: Model | null = await this.findOneBy({
      query: {},
      select: { requireTwoFactorAuthForMasterAdmins: true },
      props: { isRoot: true },
    });

    return config?.requireTwoFactorAuthForMasterAdmins === true;
  }

  /*
   * Whether a master admin has turned on Suggest Every Account When
   * Inviting (GlobalConfig.suggestServerAccountsWhenInviting, #9744): the
   * column as it is stored, false while it was never set. Whether it applies
   * - never on OneUptime Cloud, only to someone who may invite - is
   * InviteSuggestions.mayFindServerAccounts's to say. Read afresh on every
   * ask, with nothing kept: the email box asks at most once per pause in
   * typing, and a switch turned off holds on every server at once.
   */
  @CaptureSpan()
  public async getSuggestServerAccountsWhenInviting(): Promise<boolean> {
    const config: Model | null = await this.findOneBy({
      query: {},
      select: { suggestServerAccountsWhenInviting: true },
      props: { isRoot: true },
    });

    return Boolean(config?.suggestServerAccountsWhenInviting);
  }

  /*
   * Whether push notifications are turned off for the whole server. Throws
   * when it cannot be read, and keeps nothing: the push sender refuses
   * rather than take a failed read for "on", since the switch is there for
   * installations whose rules let nothing out through the push services.
   */
  @CaptureSpan()
  public async getPushNotificationsTurnedOff(): Promise<boolean> {
    const key: string = "global";
    const cached: boolean | undefined =
      this.pushNotificationsTurnedOffCache.get(key);

    if (cached !== undefined) {
      return cached;
    }

    const generation: number = this.pushNotificationsTurnedOffGeneration;

    const config: Model | null = await this.findOneBy({
      query: {},
      select: { disablePushNotifications: true },
      props: { isRoot: true },
    });

    const value: boolean = Boolean(config?.disablePushNotifications);

    // Kept only while no write dropped the copy during the read.
    if (generation === this.pushNotificationsTurnedOffGeneration) {
      this.pushNotificationsTurnedOffCache.set(
        key,
        value,
        PUSH_NOTIFICATIONS_TURNED_OFF_CACHE_TTL_MS,
      );
    }

    return value;
  }

  // Drops this server's copy of the push switch, so the next push reads it.
  public forgetPushNotificationsTurnedOff(): void {
    this.pushNotificationsTurnedOffGeneration++;
    this.pushNotificationsTurnedOffCache.clear();
  }

  /*
   * Whether SMS and call notifications may be sent to unverified phone numbers
   * added by an administrator (issue #11265). Always false on OneUptime Cloud
   * (IsBillingEnabled), regardless of any value stored in GlobalConfig.
   */
  @CaptureSpan()
  public async getAllowUnverifiedAdminPhoneNotifications(
    isBillingEnabled: boolean = IsBillingEnabled,
  ): Promise<boolean> {
    if (isBillingEnabled) {
      return false;
    }

    const key: string = "global";
    const cached: boolean | undefined =
      this.unverifiedAdminPhoneNotificationsCache.get(key);

    if (cached !== undefined) {
      return cached;
    }

    const generation: number = this.unverifiedAdminPhoneNotificationsGeneration;

    const config: Model | null = await this.findOneBy({
      query: {},
      select: { allowUnverifiedAdminPhoneNotifications: true },
      props: { isRoot: true },
    });

    const value: boolean = Boolean(
      config?.allowUnverifiedAdminPhoneNotifications,
    );

    if (generation === this.unverifiedAdminPhoneNotificationsGeneration) {
      this.unverifiedAdminPhoneNotificationsCache.set(key, value, 10_000);
    }

    return value;
  }

  public forgetAllowUnverifiedAdminPhoneNotifications(): void {
    this.unverifiedAdminPhoneNotificationsGeneration++;
    this.unverifiedAdminPhoneNotificationsCache.clear();
  }

  /*
   * The default ingestion budgets every project gets, and the warning and
   * reset beside them: valid values only, normalized as they are shown. A
   * default of 0 is refused - leaving it empty is how "no limit" is said.
   */
  public static applyTelemetryIngestionBudgetRules(
    data: Record<string, unknown>,
  ): void {
    TelemetryIngestionBudgetValidation.applyBudgetColumnRules(data, {
      allowZero: false,
    });
    TelemetryIngestionBudgetValidation.applyInstanceSettingRules(data);
  }

  /*
   * The server's limits on how long projects keep resolved incidents and
   * alerts (issue #6941): each maximum and each new-project default one of
   * the project choices, or empty (null; 0 is read as empty too) - no
   * maximum, and Never. A default longer than its maximum is refused, for
   * the maximum written with it or, when the write leaves it out, the one
   * stored (`stored`); a maximum lowered below the stored default takes the
   * default down with it, so a new project never starts beyond what it may
   * keep. A write that names none of the four is not judged on them.
   */
  public static applyResolvedRecordRetentionLimitRules(
    data: Record<string, unknown>,
    stored: Record<string, unknown>,
  ): void {
    for (const limit of RESOLVED_RECORD_RETENTION_LIMIT_COLUMNS) {
      const writesMaximum: boolean = data[limit.maximumColumn] !== undefined;
      const writesDefault: boolean = data[limit.defaultColumn] !== undefined;

      if (writesMaximum) {
        const problem: string | null = getResolvedRecordRetentionMaximumProblem(
          data[limit.maximumColumn],
          limit.kind,
        );

        if (problem) {
          throw new BadDataException(problem);
        }

        data[limit.maximumColumn] = toResolvedRecordRetentionServerValue(
          data[limit.maximumColumn],
        );
      }

      const maximumInDays: number | undefined =
        readResolvedRecordRetentionMaximumInDays(
          writesMaximum
            ? data[limit.maximumColumn]
            : stored[limit.maximumColumn],
        );

      if (writesDefault) {
        const problem: string | null = getResolvedRecordRetentionDefaultProblem(
          {
            value: data[limit.defaultColumn],
            kind: limit.kind,
            maximumInDays: maximumInDays,
          },
        );

        if (problem) {
          throw new BadDataException(problem);
        }

        data[limit.defaultColumn] = toResolvedRecordRetentionServerValue(
          data[limit.defaultColumn],
        );

        continue;
      }

      if (!writesMaximum || maximumInDays === undefined) {
        continue;
      }

      const storedDefault: number = readResolvedRecordRetentionDefaultInDays(
        stored[limit.defaultColumn],
      );

      if (
        storedDefault !== KEEP_EVERY_RESOLVED_RECORD &&
        storedDefault > maximumInDays
      ) {
        data[limit.defaultColumn] = maximumInDays;
      }
    }
  }

  /*
   * How long a self-hosted server keeps its notification logs and its run
   * logs (issue #12202, Types/Retention/LogRetention), and its checks in full
   * (issue #12203, Types/Retention/StoredCheckRetention), and how long a
   * server keeps its monitors' status history (issue #12211, Types/
   * Retention/MonitorStatusHistoryRetention): each one of its choices, or
   * empty (null, "" or 0) to keep every log of the kind, every check in
   * full, or every status change, stored as null. Any other number is
   * refused: a typo must never delete or trim more than was meant, and no
   * status history shorter than an SLO looks back can be picked. A write
   * that names none of them is not judged on them.
   */
  public static applyLogRetentionRules(data: Record<string, unknown>): void {
    const lengths: ReadonlyArray<RetentionLengthChoices & { column: string }> =
      [
        ...LOG_RETENTION_POLICIES,
        FULL_CHECK_RETENTION,
        MONITOR_STATUS_HISTORY_RETENTION,
      ];

    for (const policy of lengths) {
      if (data[policy.column] === undefined) {
        continue;
      }

      const problem: string | null = getLogRetentionProblem(
        policy,
        data[policy.column],
      );

      if (problem) {
        throw new BadDataException(problem);
      }

      data[policy.column] = toLogRetentionServerValue(data[policy.column]);
    }
  }

  /*
   * The stored limits applyResolvedRecordRetentionLimitRules weighs a write
   * against: read only when the write names one of them.
   */
  private async applyResolvedRecordRetentionLimitRulesOnUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    const isLimitWrite: boolean = RESOLVED_RECORD_RETENTION_LIMIT_COLUMNS.some(
      (limit: ResolvedRecordRetentionLimitColumns): boolean => {
        return (
          data[limit.maximumColumn] !== undefined ||
          data[limit.defaultColumn] !== undefined
        );
      },
    );

    if (!isLimitWrite) {
      return;
    }

    const select: Record<string, boolean> = {};

    for (const limit of RESOLVED_RECORD_RETENTION_LIMIT_COLUMNS) {
      select[limit.maximumColumn] = true;
      select[limit.defaultColumn] = true;
    }

    const current: Model | null = await this.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: select,
      props: {
        isRoot: true,
      },
    });

    const stored: Record<string, unknown> = {};

    for (const column of Object.keys(select)) {
      stored[column] = current?.getColumnValue(column);
    }

    Service.applyResolvedRecordRetentionLimitRules(data, stored);
  }

  /*
   * The server's limits on how long projects keep telemetry data (issue
   * #11838): maxTelemetryRetentionInDays and defaultTelemetryRetentionInDays,
   * each a whole number of days (1..3650) or empty (null = no limit / 15-day
   * product default). A default longer than the maximum is refused; lowering
   * the maximum below the stored default brings the default down with it.
   */
  public static applyTelemetryRetentionLimitRules(
    data: Record<string, unknown>,
    stored: Record<string, unknown>,
  ): void {
    const writesMax: boolean =
      data[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN] !== undefined;
    const writesDefault: boolean =
      data[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN] !== undefined;

    if (!writesMax && !writesDefault) {
      return;
    }

    if (writesMax) {
      const problem: string | null = getTelemetryRetentionLimitProblem({
        value: data[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN],
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      });

      if (problem) {
        throw new BadDataException(problem);
      }

      data[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN] =
        normalizeTelemetryRetentionLimitValue(
          data[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN],
        );
    }

    const effectiveMax: number | null = readTelemetryRetentionLimitDays(
      writesMax
        ? data[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN]
        : stored[GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN],
    );

    if (writesDefault) {
      const problem: string | null = getTelemetryRetentionDefaultProblem({
        value: data[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN],
        maxInDays: effectiveMax,
      });

      if (problem) {
        throw new BadDataException(problem);
      }

      data[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN] =
        normalizeTelemetryRetentionLimitValue(
          data[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN],
        );

      return;
    }

    if (writesMax && effectiveMax !== null) {
      const storedDefault: number | null = readTelemetryRetentionLimitDays(
        stored[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN],
      );

      if (storedDefault !== null && storedDefault > effectiveMax) {
        data[GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN] = effectiveMax;
      }
    }
  }

  private async applyTelemetryRetentionLimitRulesOnUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    if (!isTelemetryRetentionServerLimitTouched(data)) {
      return;
    }

    const current: Model | null = await this.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        maxTelemetryRetentionInDays: true,
        defaultTelemetryRetentionInDays: true,
      },
      props: {
        isRoot: true,
      },
    });

    const stored: Record<string, unknown> = {
      [GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN]: current?.getColumnValue(
        GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN,
      ),
      [GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN]:
        current?.getColumnValue(
          GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN,
        ),
    };

    Service.applyTelemetryRetentionLimitRules(data, stored);
  }

  /*
   * How the server signs in to Amazon SES (#7000): an access key, the
   * server's own IAM role, or nothing written (an access key, as before).
   * Anything else is refused with what it may be. Signing in with the IAM
   * role stores no key, so the access key it signed in with before is
   * cleared in the same write: a key nothing uses any more is only one more
   * to leak.
   */
  public static applyAmazonSesAuthenticationRules(
    data: Record<string, unknown>,
  ): void {
    const value: unknown = data["amazonSesAuthenticationType"];

    if (value === undefined || value === null) {
      return;
    }

    if (value === "") {
      data["amazonSesAuthenticationType"] = null;
      return;
    }

    if (!isAmazonSesAuthenticationType(value)) {
      throw new BadDataException(
        `Amazon SES's Authentication Type must be "${AmazonSesAuthenticationType.AccessKey}" or "${AmazonSesAuthenticationType.ServerIamRole}".`,
      );
    }

    if (value === AmazonSesAuthenticationType.ServerIamRole) {
      data["amazonSesAccessKeyId"] = null;
      data["amazonSesSecretAccessKey"] = null;
    }
  }

  /*
   * How long sign-ins last (Types/UserSession/SessionLength.ts): each length
   * a write sets is a whole number of minutes in its range, or empty for
   * the default, and the switch that gives SSO sign-ins their own is true or
   * false. Anything else is refused with what it may be - an unclear value
   * never shortens or lengthens anyone's sign-in. Whether the write may set
   * them at all (the Enterprise license) is EditionPermissions' to decide,
   * before this.
   */
  public static assertSessionLengthsAreValid(data: unknown): void {
    if (!data || typeof data !== "object") {
      return;
    }

    for (const column of SESSION_LENGTH_SETTING_COLUMNS) {
      const problem: string | null = getSessionLengthSettingProblem(
        column,
        (data as Record<string, unknown>)[column],
      );

      if (problem) {
        throw new BadDataException(problem);
      }
    }
  }

  // Whether a write sets any of the session length setting's columns.
  public static writesSessionLengths(data: unknown): boolean {
    if (!data || typeof data !== "object") {
      return false;
    }

    return SESSION_LENGTH_SETTING_COLUMNS.some(
      (column: SessionLengthSettingColumn): boolean => {
        return (data as Record<string, unknown>)[column] !== undefined;
      },
    );
  }

  /*
   * A change to how long sign-ins last applies to the people signed in
   * now: this server and every other one read the lengths again at once
   * (RealtimeAccessChanges), and every session they have already ended is
   * ended (UserSessionService.endSessionsPastLengths) - its live updates
   * with it. A failure to end them never fails the change: those sessions
   * are refused at their next request and refresh all the same, as both
   * ask the lengths.
   */
  private async applySessionLengthsChange(): Promise<void> {
    EnterpriseEdition.forgetUserSessionLengths();

    RealtimeAccessChanges.announce({
      kind: RealtimeAccessChangeKind.SessionLengthsChanged,
    });

    try {
      const lengths: SessionLengths | null =
        await EnterpriseEdition.getUserSessionLengths();
      const ended: number =
        await UserSessionService.endSessionsPastLengths(lengths);

      if (ended > 0) {
        logger.info(
          `GlobalConfigService: the session lengths changed; ${ended} session(s) past them were ended.`,
        );
      }
    } catch (err) {
      logger.error(
        "GlobalConfigService: the session lengths changed, but the sessions past them could not be ended now; each is refused at its next request instead.",
      );
      logger.error(err);
    }
  }

  // A new signing secret for the server's SMS and call gateway.
  public static generateCallAndSmsGatewaySecret(): string {
    return crypto
      .randomBytes(CALL_AND_SMS_GATEWAY_SECRET_BYTES)
      .toString("hex");
  }

  /*
   * Drops this server's cached instance-wide sign-in rules - Require SSO to
   * Sign In, and what it knows of the global SSO and OIDC providers (whether
   * each is on, and the projects it signs people in to) - so the next
   * request reads them again. Called when they change, here or on another
   * server (RealtimeAccessChanges).
   */
  public forgetSignInRules(): void {
    this.forgetRequireSsoForLogin();
    clearGlobalSsoAuthorizationCaches();
  }

  // Drops this server's copy of Require SSO to Sign In, and the read in flight.
  private forgetRequireSsoForLogin(): void {
    this.requireSsoForLoginCache.clear();
    this.requireSsoForLoginLookup = null;
  }

  /*
   * Instance-wide: must every user sign in with SSO to access projects?
   * (Master admins are exempted by the enforcement layer, not here.) Kept
   * for 60s, or read from the row - by one read for every caller asking at
   * once. Throws when it cannot be read, and keeps nothing: a read that
   * fails is no answer, and callers refuse rather than take it for "not
   * required" (UserMiddleware.getUserTenantAccessPermissionWithTenantId).
   */
  @CaptureSpan()
  public async getRequireSsoForLogin(): Promise<boolean> {
    const key: string = "global";
    const cached: boolean | undefined = this.requireSsoForLoginCache.get(key);
    if (cached !== undefined) {
      return cached;
    }

    const inFlight: Promise<boolean> | null = this.requireSsoForLoginLookup;

    if (inFlight) {
      return await inFlight;
    }

    const lookup: Promise<boolean> = this.findOneBy({
      query: {},
      select: { requireSsoForLogin: true },
      props: { isRoot: true },
    })
      .then((config: Model | null): boolean => {
        const value: boolean = Boolean(config?.requireSsoForLogin);

        // Only while this read is still the current one (see requireSsoForLoginLookup).
        if (this.requireSsoForLoginLookup === lookup) {
          this.requireSsoForLoginCache.set(key, value, 60_000);
        }

        return value;
      })
      .finally((): void => {
        if (this.requireSsoForLoginLookup === lookup) {
          this.requireSsoForLoginLookup = null;
        }
      });

    this.requireSsoForLoginLookup = lookup;

    return await lookup;
  }

  @CaptureSpan()
  public async getTelegramWebhookSecretToken(): Promise<string | undefined> {
    while (true) {
      const generation: string =
        await this.getTelegramWebhookSecretTokenGeneration();
      const cacheKey: string =
        this.getTelegramWebhookSecretTokenCacheKey(generation);
      const cached: string | null = await GlobalCache.getString(
        TELEGRAM_WEBHOOK_SECRET_CACHE_NAMESPACE,
        cacheKey,
      );

      if (cached !== null) {
        return cached === TELEGRAM_WEBHOOK_SECRET_MISSING_VALUE
          ? undefined
          : cached;
      }

      const existingLoad: TelegramWebhookSecretTokenLoad | undefined =
        this.telegramWebhookSecretTokenLoad;

      /*
       * Cache expiry is visible to every public webhook request at once. Share
       * the database read for that generation so a burst cannot turn one
       * expiry into one root Postgres query per request.
       */
      const load: TelegramWebhookSecretTokenLoad =
        existingLoad?.generation === generation
          ? existingLoad
          : {
              generation,
              promise: this.loadTelegramWebhookSecretToken(
                generation,
                cacheKey,
              ),
            };

      if (load !== existingLoad) {
        this.telegramWebhookSecretTokenLoad = load;
      }

      try {
        const result: TelegramWebhookSecretTokenLoadResult = await load.promise;

        /*
         * A rotation that completed during the database read makes the result
         * unreachable through the new generation key. Loop so this request
         * also joins the new generation instead of authenticating with the
         * value that was retired while it waited.
         */
        if (result.isCurrentGeneration) {
          return result.value;
        }
      } finally {
        /*
         * An invalidation can start a newer-generation load while this one is
         * still pending. The older promise must not clear that newer flight.
         */
        if (this.telegramWebhookSecretTokenLoad === load) {
          this.telegramWebhookSecretTokenLoad = undefined;
        }
      }
    }
  }

  private async getTelegramWebhookSecretTokenGeneration(): Promise<string> {
    return (
      (await GlobalCache.getString(
        TELEGRAM_WEBHOOK_SECRET_CACHE_NAMESPACE,
        TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY,
      )) || TELEGRAM_WEBHOOK_SECRET_INITIAL_GENERATION
    );
  }

  private getTelegramWebhookSecretTokenCacheKey(generation: string): string {
    return `telegram-webhook-secret:${generation}`;
  }

  private async loadTelegramWebhookSecretToken(
    generation: string,
    cacheKey: string,
  ): Promise<TelegramWebhookSecretTokenLoadResult> {
    const config: Model | null = await this.findOneBy({
      query: {
        _id: ObjectID.getZeroObjectID().toString(),
      },
      select: {
        telegramWebhookSecretToken: true,
      },
      props: {
        isRoot: true,
      },
    });
    const value: string | undefined =
      config?.telegramWebhookSecretToken?.trim() || undefined;

    /*
     * A read begun before a rotation may return after the update has committed.
     * Check the shared generation before populating Redis; an old replica can
     * still finish its query, but it cannot republish the retired value under
     * the generation every other replica now reads.
     */
    if (generation !== (await this.getTelegramWebhookSecretTokenGeneration())) {
      return {
        value: undefined,
        isCurrentGeneration: false,
      };
    }

    await GlobalCache.setString(
      TELEGRAM_WEBHOOK_SECRET_CACHE_NAMESPACE,
      cacheKey,
      value || TELEGRAM_WEBHOOK_SECRET_MISSING_VALUE,
      { expiresInSeconds: TELEGRAM_WEBHOOK_SECRET_CACHE_TTL_SECONDS },
    );

    return {
      value,
      isCurrentGeneration:
        generation === (await this.getTelegramWebhookSecretTokenGeneration()),
    };
  }

  private async rotateTelegramWebhookSecretTokenGeneration(): Promise<void> {
    await GlobalCache.setString(
      TELEGRAM_WEBHOOK_SECRET_CACHE_NAMESPACE,
      TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY,
      ObjectID.generate().toString(),
      { expiresInSeconds: TELEGRAM_WEBHOOK_SECRET_GENERATION_TTL_SECONDS },
    );
  }

  /*
   * While the GLOBAL_TWILIO_ environment variables set the server's Twilio
   * account (#7515), its saved columns are not what sends, so a write to
   * them - Admin Dashboard > Settings > Call and SMS, or the API - is
   * refused with where the account is changed instead: one that went
   * through would say "Saved" and change nothing. An explicit null counts as
   * a write. OneUptime's own writes (props.isRoot: the data migrations) go
   * through, and change nothing that is sent either.
   */
  public assertTwilioAccountNotSetByEnvironment(
    data: unknown,
    props: DatabaseCommonInteractionProps | undefined,
  ): void {
    if (props?.isRoot) {
      return;
    }

    const written: boolean = SERVER_TWILIO_ACCOUNT_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | null)?.[column as string] !==
          undefined
        );
      },
    );

    if (!written || !getServerTwilioEnvironment().isSet) {
      return;
    }

    throw new BadDataException(SERVER_TWILIO_SET_BY_ENVIRONMENT_MESSAGE);
  }

  /*
   * While GLOBAL_TWILIO_CALL_VOICE sets the voice of the server's calls
   * (#11064), the voice saved here is not the one calls speak with, so a
   * write to it - the Call Voice card, or the API - is refused with where
   * the voice is changed instead: one that went through would say "Saved"
   * and change nothing. It is its own variable, set with or without the
   * account's. An explicit null counts as a write; OneUptime's own writes
   * (props.isRoot) go through, and change nothing a call says.
   */
  public assertTwilioCallVoiceNotSetByEnvironment(
    data: unknown,
    props: DatabaseCommonInteractionProps | undefined,
  ): void {
    if (props?.isRoot) {
      return;
    }

    const written: boolean =
      (data as Record<string, unknown> | null)?.["twilioCallVoice"] !==
      undefined;

    if (!written || !getServerTwilioCallVoice().isSet) {
      return;
    }

    throw new BadDataException(
      SERVER_TWILIO_CALL_VOICE_SET_BY_ENVIRONMENT_MESSAGE,
    );
  }

  /*
   * While GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE sets whether projects
   * choose the voice of their calls (#11462), the switch saved here is not
   * the one calls and projects read, so a write to it - the Project Call
   * Voices card, or the API - is refused with where it is changed instead:
   * one that went through would say "Saved" and change nothing. An explicit
   * null counts as a write; OneUptime's own writes (props.isRoot) go
   * through, and change nothing a call says. On OneUptime Cloud the
   * variable is never the switch, and turning it on there is refused anyway
   * (assertProjectCallVoicesAreOffered).
   */
  public assertProjectCallVoicesNotSetByEnvironment(
    data: unknown,
    props: DatabaseCommonInteractionProps | undefined,
  ): void {
    if (props?.isRoot) {
      return;
    }

    const written: boolean =
      (data as Record<string, unknown> | null)?.[
        "letProjectsChooseCallVoice"
      ] !== undefined;

    if (!written || !getServerTwilioProjectCallVoices().isSet) {
      return;
    }

    throw new BadDataException(
      SERVER_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE_SET_BY_ENVIRONMENT_MESSAGE,
    );
  }

  /*
   * Whether the server lets projects choose the voice of their calls through
   * its Twilio account (#11065), as the calls and a project's write of its
   * voice read it: what GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE says
   * once it is set (#11462) - with no read of the row - else the switch
   * saved here. Never on OneUptime Cloud. A read of the row that fails
   * throws: each caller says what a switch it cannot read means to it.
   */
  @CaptureSpan()
  public async canProjectsChooseCallVoice(): Promise<boolean> {
    if (IsBillingEnabled) {
      return false;
    }

    const environment: ServerTwilioProjectCallVoicesReading =
      getServerTwilioProjectCallVoices();

    if (environment.isSet) {
      return ProjectCallVoice.areOffered({
        isBillingEnabled: IsBillingEnabled,
        letProjectsChooseCallVoice: environment.letProjectsChoose,
      });
    }

    const config: Model | null = await this.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: { letProjectsChooseCallVoice: true },
      props: { isRoot: true },
    });

    return ProjectCallVoice.areOffered({
      isBillingEnabled: IsBillingEnabled,
      letProjectsChooseCallVoice: getLetProjectsChooseCallVoice(
        config?.letProjectsChooseCallVoice,
      ),
    });
  }

  /*
   * While the GLOBAL_EMAIL_ environment variables set the server's email
   * settings (#7738), its saved columns (SERVER_EMAIL_COLUMNS) are not what
   * sends, so a write to them - Admin Dashboard > Settings > Emails, or the
   * API - is refused with where the settings are changed instead: one that
   * went through would say "Saved" and change nothing. An explicit null
   * counts as a write. OneUptime's own writes (props.isRoot: the data
   * migrations) go through, and change nothing that is sent either.
   */
  public assertEmailSettingsNotSetByEnvironment(
    data: unknown,
    props: DatabaseCommonInteractionProps | undefined,
  ): void {
    if (props?.isRoot) {
      return;
    }

    const written: boolean = SERVER_EMAIL_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | null)?.[column as string] !==
          undefined
        );
      },
    );

    if (!written || !getServerEmailEnvironment().isSet) {
      return;
    }

    throw new BadDataException(SERVER_EMAIL_SET_BY_ENVIRONMENT_MESSAGE);
  }

  /*
   * THE SERVER'S EMAIL SETTINGS WAIT UNTIL THE MASTER ADMIN'S SESSION
   * CONFIRMS IT'S THEM (#10216, Utils/Reauthentication).
   *
   * They decide which mail server carries every email OneUptime sends: a
   * password reset link, a sign-in link, the link that confirms a new
   * address. Whoever held a master admin's session, without their
   * password, could point them at a mail server of their own and reset
   * anyone's password through it. So a write to them (SERVER_EMAIL_COLUMNS)
   * - Admin Dashboard > Settings > Emails, or the API - is refused until the
   * session has confirmed, and goes through once it has. The master API key
   * has no session, and is refused. OneUptime's own writes (props.isRoot:
   * the data migrations) are not asked. After the refusal of a write the
   * environment overrides, so nobody confirms for a change that cannot
   * happen.
   */
  public async assertEmailSettingsChangeIsConfirmed(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (updateBy.props.isRoot) {
      return;
    }

    const written: boolean = SERVER_EMAIL_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (updateBy.data as Record<string, unknown> | null)?.[
            column as string
          ] !== undefined
        );
      },
    );

    if (!written) {
      return;
    }

    await Reauthentication.assertConfirmed(
      updateBy.props,
      ReauthenticationPurpose.AdminChange,
    );
  }

  /*
   * TURNING THE MASTER API KEY BACK ON WAITS UNTIL THE MASTER ADMIN'S
   * SESSION CONFIRMS IT'S THEM (#10330, Utils/Reauthentication).
   *
   * The key is root in every project, and Admin Dashboard > Settings > API
   * Key's Enabled switch turns a key that was turned off back on. Its value
   * cannot be read back, so whoever holds the session cannot use it - but
   * whoever holds the key, a script or someone who has left, could again.
   * So a write that turns it on (isMasterApiKeyEnabled: anything but false
   * or null) is refused until the session has confirmed, as making a new
   * key is (POST /global-config/master-api-key, #10216), and goes through
   * once it has: the Admin Dashboard asks and sends it again. The master
   * API key has no session, and is refused. Turning it off asks nothing: it
   * only takes a way in away, and must be possible at once. OneUptime's own
   * writes (props.isRoot: createMasterApiKey) are not asked. On a create as
   * on an update: the API reaches both.
   */
  public async assertMasterApiKeyTurnOnIsConfirmed(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): Promise<void> {
    if (props.isRoot || !Service.turnsMasterApiKeyOn(data)) {
      return;
    }

    await Reauthentication.assertConfirmed(
      props,
      ReauthenticationPurpose.AdminChange,
    );
  }

  /*
   * Whether a write turns the master API key on: it writes
   * isMasterApiKeyEnabled, as anything that is not off (false) or unset
   * (null). A value that is not a boolean counts as on, so a write the
   * database would read as true is never let through unasked.
   */
  public static turnsMasterApiKeyOn(data: unknown): boolean {
    const value: unknown = (
      data as Record<string, unknown> | null | undefined
    )?.["isMasterApiKeyEnabled"];

    return value !== undefined && value !== null && value !== false;
  }

  /*
   * What the server's log says when someone turns the master API key on or
   * off (#10330), and who: a master admin by their id, or a key by its name
   * - the master API key turning itself off. Null for a write that does not
   * switch it, and for OneUptime's own (a new key, createMasterApiKey,
   * which keeps who made it on the key itself).
   */
  public static getMasterApiKeySwitchLogLine(data: {
    data: unknown;
    props: DatabaseCommonInteractionProps;
  }): string | null {
    const value: unknown = (
      data.data as Record<string, unknown> | null | undefined
    )?.["isMasterApiKeyEnabled"];

    if (value === undefined || data.props.isRoot) {
      return null;
    }

    const state: string = Service.turnsMasterApiKeyOn(data.data) ? "on" : "off";

    let by: string = "a request with no user";

    if (data.props.sessionId && data.props.userId) {
      by = `master admin ${data.props.userId.toString()}`;
    } else if (data.props.apiKeyName) {
      by = `the API key "${data.props.apiKeyName}"`;
    } else if (data.props.userId) {
      by = `user ${data.props.userId.toString()}`;
    }

    return `The master API key was turned ${state} by ${by}.`;
  }

  /*
   * NO LONGER REQUIRING TWO-FACTOR AUTHENTICATION OF MASTER ADMINS WAITS
   * UNTIL THE MASTER ADMIN'S SESSION CONFIRMS IT'S THEM (#13125,
   * Utils/Reauthentication), as no longer requiring it of one user does
   * (UserAPI's set-two-factor-auth-required): it takes the second step out
   * of every master admin's sign-in whose own is off, so whoever held a
   * master admin's session, without their password and second step, could
   * open the server to a stolen password. So a write that turns it off
   * (requireTwoFactorAuthForMasterAdmins: anything but true) is refused
   * until the session has confirmed, and goes through once it has: the
   * Admin Dashboard asks and sends it again. Turning it on only adds a
   * step, and asks nothing. OneUptime's own writes (props.isRoot) are not
   * asked.
   */
  public async assertMasterAdminTwoFactorTurnOffIsConfirmed(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (
      updateBy.props.isRoot ||
      !Service.turnsMasterAdminTwoFactorRequirementOff(updateBy.data)
    ) {
      return;
    }

    await Reauthentication.assertConfirmed(
      updateBy.props,
      ReauthenticationPurpose.AdminChange,
    );
  }

  /*
   * Whether a write turns two-factor authentication for master admins off:
   * it writes requireTwoFactorAuthForMasterAdmins, as anything but true. A
   * value that is not a boolean counts as off, so a write that would read
   * as off is never let through unasked.
   */
  public static turnsMasterAdminTwoFactorRequirementOff(
    data: unknown,
  ): boolean {
    const value: unknown = (
      data as Record<string, unknown> | null | undefined
    )?.["requireTwoFactorAuthForMasterAdmins"];

    return value !== undefined && value !== true;
  }

  /*
   * Two-factor authentication for master admins, once a write of it is
   * saved (#13125), read back as the database holds it - what every sign-in
   * reads, whatever value the write carried. Required - turned on, or saved
   * on again - every master admin it covers whose own two-factor
   * authentication is off is signed out, but in the session that saved it,
   * as Require Two Factor Auth signs one person out: no master admin's
   * session stays signed in with a password alone. Their next sign-in asks
   * for their second step, or has them set one up. Recorded for whoever
   * runs the server, required or not, with who did it. Never fails the
   * write, which is saved: what could not be read back or ended is logged,
   * and while it is required every such sign-in asks all the same.
   */
  private async applyMasterAdminTwoFactorRequirementChange(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (
      (updateBy.data as { requireTwoFactorAuthForMasterAdmins?: unknown })
        .requireTwoFactorAuthForMasterAdmins === undefined
    ) {
      return;
    }

    const by: string = Service.getMasterAdminTwoFactorChangedBy(updateBy.props);

    try {
      if (!(await this.getRequireTwoFactorAuthForMasterAdmins())) {
        logger.info(
          `Two-factor authentication is not required of master admins, saved by ${by}.`,
        );
        return;
      }

      const signedOut: number =
        await MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt(
          { exceptSessionId: updateBy.props.sessionId },
        );

      logger.info(
        `Two-factor authentication is required of master admins, saved by ${by}. Master admins without it signed out: ${signedOut}.`,
      );
    } catch (err) {
      logger.error(
        `Two-factor authentication for master admins was saved by ${by}, but it could not be read back, or the sessions of master admins without it could not be ended. While it is required, each of them is asked for it at their next sign-in.`,
      );
      logger.error(err);
    }
  }

  /*
   * Who saved two-factor authentication for master admins, as the server's
   * log names them: a master admin's session, an API key by its name - the
   * master API key - or OneUptime itself.
   */
  private static getMasterAdminTwoFactorChangedBy(
    props: DatabaseCommonInteractionProps,
  ): string {
    if (props.isRoot) {
      return "OneUptime";
    }

    if (props.sessionId && props.userId) {
      return `master admin ${props.userId.toString()}`;
    }

    if (props.apiKeyName) {
      return `the API key "${props.apiKeyName}"`;
    }

    if (props.userId) {
      return `user ${props.userId.toString()}`;
    }

    return "a request with no user";
  }

  /*
   * Refuses any write to ROOT_ONLY_LICENSE_COLUMNS that does not come from
   * OneUptime itself. An explicit null counts as a write: clearing the license
   * token is as much a forgery as setting one.
   */
  public assertLicenseColumnsWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const writtenColumns: Array<string> = ROOT_ONLY_LICENSE_COLUMNS.filter(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown>)[column as string] !== undefined
        );
      },
    ).map((column: keyof Model): string => {
      return column as string;
    });

    if (writtenColumns.length === 0) {
      return;
    }

    throw new NotAuthorizedException(
      `${writtenColumns.join(", ")} can only be changed by OneUptime itself. ` +
        "Use Settings > License in the Admin Dashboard to activate or refresh the Enterprise license.",
    );
  }

  /*
   * Refuses any write to ROOT_ONLY_BRANDING_COLUMNS that does not come from
   * OneUptime itself. The refusal is the generic "not allowed" a column a
   * caller may not write gets, naming no column: the generic API must not
   * confirm that these columns exist.
   */
  public assertBrandingColumnsWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_BRANDING_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown>)[column as string] !== undefined
        );
      },
    );

    if (isWritten) {
      throw new NotAuthorizedException(
        "You do not have permission to change these settings.",
      );
    }
  }

  /*
   * Refuses any write to ROOT_ONLY_UPDATE_CHECK_COLUMNS that does not come
   * from the update check itself. An explicit null counts as a write:
   * clearing the advisories hides them as surely as replacing them.
   */
  public assertUpdateCheckColumnsWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const writtenColumns: Array<string> = ROOT_ONLY_UPDATE_CHECK_COLUMNS.filter(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown>)[column as string] !== undefined
        );
      },
    ).map((column: keyof Model): string => {
      return column as string;
    });

    if (writtenColumns.length === 0) {
      return;
    }

    throw new NotAuthorizedException(
      `${writtenColumns.join(", ")} can only be changed by OneUptime's daily update check.`,
    );
  }

  /*
   * Refuses any write to ROOT_ONLY_MIGRATED_VERSION_COLUMNS that does not
   * come from OneUptime itself. An explicit null counts as a write: it lets
   * the next upgrade through unchecked.
   */
  public assertMigratedVersionWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_MIGRATED_VERSION_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "The version this database is migrated to (lastMigratedVersion) is written by OneUptime as its migrations complete, and cannot be changed.",
    );
  }

  /*
   * Refuses any write to ROOT_ONLY_SENDING_HEALTH_COLUMNS that does not come
   * from OneUptime itself. An explicit null counts as a write.
   */
  public assertSendingHealthWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SENDING_HEALTH_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "serverSendingHealth is written by OneUptime as it sends, and cannot be changed.",
    );
  }

  /*
   * Refuses a write of the setup checklist's choices by anyone but
   * OneUptime itself (ROOT_ONLY_SERVER_SETUP_COLUMNS): they are made through
   * the checklist's routes, which say who chose.
   */
  public assertServerSetupChoicesWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SERVER_SETUP_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "serverSetupChoices is changed on the server's setup checklist, and cannot be written here.",
    );
  }

  /*
   * Refuses a write of the backup script's last run by anyone but OneUptime
   * itself (ROOT_ONLY_BACKUP_SCRIPT_COLUMNS): only `npm run backup` says it
   * ran, with the server's cluster key. An explicit null counts as a write.
   */
  public assertBackupScriptRunWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_BACKUP_SCRIPT_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "Only npm run backup writes backupScriptLastRun, so it cannot be changed here.",
    );
  }

  /*
   * Refuses a write of the scheduled doctor's reports by anyone but
   * OneUptime itself (ROOT_ONLY_HOST_CHECKS_COLUMNS): only the doctors say
   * what they saw, with the server's cluster key. An explicit null counts
   * as a write.
   */
  public assertHostChecksWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_HOST_CHECKS_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "Only the scheduled doctor writes hostChecks, so it cannot be changed here.",
    );
  }

  /*
   * Refuses a write of what the server-alerts job last told by anyone but
   * OneUptime itself (ROOT_ONLY_SERVER_ALERT_COLUMNS). An explicit null
   * counts as a write.
   */
  public assertServerAlertStateWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SERVER_ALERT_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "OneUptime writes serverAlertState as it tells master admins, so it cannot be changed.",
    );
  }

  /*
   * Refuses a write of the alert destinations by anyone but OneUptime
   * itself (ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS): they are added
   * and removed on the Outage Notifications card. An explicit null counts
   * as a write.
   */
  public assertServerAlertDestinationsWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SERVER_ALERT_DESTINATION_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "Alert destinations are added and removed on the Outage Notifications card, so they cannot be changed here.",
    );
  }

  /*
   * Refuses a write of what the server remembers of its Slack and Microsoft
   * Teams apps by anyone but OneUptime itself
   * (ROOT_ONLY_WORKSPACE_APP_HEALTH_COLUMNS). An explicit null counts as a
   * write.
   */
  public assertWorkspaceAppHealthWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_WORKSPACE_APP_HEALTH_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "OneUptime writes slackAppHealth and microsoftTeamsAppHealth as Slack and Microsoft Teams are used, so they cannot be changed.",
    );
  }

  /*
   * Refuses a write of the server's products by anyone but OneUptime itself
   * (ROOT_ONLY_SERVER_PRODUCTS_COLUMNS): they are switched on Admin
   * Dashboard > Settings > Products, which says who switched them.
   */
  public assertServerProductsWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SERVER_PRODUCTS_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(
      "The products switched off on this server are changed on Admin Dashboard > Settings > Products, and cannot be written here.",
    );
  }

  /*
   * Refuses a write of the help and support settings by anyone but
   * OneUptime itself (ROOT_ONLY_HELP_AND_SUPPORT_COLUMNS). An explicit null
   * counts as a write: it puts every item back on OneUptime's own as surely
   * as a value changes one.
   */
  public assertHelpAndSupportWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_HELP_AND_SUPPORT_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(HELP_AND_SUPPORT_WRITTEN_HERE_MESSAGE);
  }

  /*
   * Refuses a write of the self-monitoring settings by anyone but OneUptime
   * itself (ROOT_ONLY_SELF_MONITORING_COLUMNS). An explicit null counts as a
   * write: it turns self-monitoring off, and forgets the project it made.
   */
  public assertSelfMonitoringWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const isWritten: boolean = ROOT_ONLY_SELF_MONITORING_COLUMNS.some(
      (column: keyof Model): boolean => {
        return (
          (data as Record<string, unknown> | undefined)?.[column as string] !==
          undefined
        );
      },
    );

    if (!isWritten) {
      return;
    }

    throw new NotAuthorizedException(SELF_MONITORING_WRITTEN_HERE_MESSAGE);
  }

  /*
   * Refuses a write of the master API key by anyone but OneUptime itself
   * (ROOT_ONLY_MASTER_API_KEY_COLUMNS). An explicit null counts as a write:
   * clearing the key takes it away as surely as replacing it.
   *
   * OneUptime's own write stores the key's hash, or nothing: a write of
   * anything else - a key as it is, which the lookup would take for one
   * stored before keys were hashed (MasterApiKey.isStoredAsWritten), or a
   * HashedString still to be hashed, which the write path would hash
   * without the key's own rules - is refused, so no path can put a key in
   * the database as it is.
   */
  public assertMasterApiKeyWrittenByRootOnly(
    data: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    const record: Record<string, unknown> | undefined = data as
      | Record<string, unknown>
      | undefined;

    const isWritten: boolean = ROOT_ONLY_MASTER_API_KEY_COLUMNS.some(
      (column: keyof Model): boolean => {
        return record?.[column as string] !== undefined;
      },
    );

    if (!isWritten) {
      return;
    }

    if (!props.isRoot) {
      throw new NotAuthorizedException(MASTER_API_KEY_WRITTEN_HERE_MESSAGE);
    }

    const value: unknown = record?.["masterApiKey"];

    if (value === undefined || value === null) {
      return;
    }

    if (
      !(value instanceof HashedString) ||
      !value.isValueHashed() ||
      !SHA_256_HEX_DIGEST.test(value.toString())
    ) {
      throw new BadDataException(
        "The master API key is stored only as its hash. Make it with GlobalConfigService.createMasterApiKey.",
      );
    }
  }

  /*
   * Makes the server's master API key (Admin Dashboard > Settings > API Key,
   * POST /global-config/master-api-key): a new random key in place of the
   * one before, which stops working at once, stored as its hash and turned
   * on - a key is made to be used, and the switch beside it turns it off.
   * Which key it is is written with it (#8903): now, the master admin who
   * made it - nobody, when OneUptime makes it for no one - and its hint.
   *
   * Answers the key. It is never stored, logged or sent again: the caller
   * shows it once.
   */
  @CaptureSpan()
  public async createMasterApiKey(data?: {
    createdByUserId?: ObjectID | null | undefined;
  }): Promise<string> {
    const masterApiKey: string = MasterApiKey.generate();

    const updated: number = await this.updateOneById({
      id: ObjectID.getZeroObjectID(),
      data: {
        masterApiKey: new HashedString(MasterApiKey.hash(masterApiKey), true),
        isMasterApiKeyEnabled: true,
        masterApiKeyCreatedAt: OneUptimeDate.getCurrentDate(),
        // The key before's maker made no part of this one.
        masterApiKeyCreatedByUserId: (data?.createdByUserId ||
          null) as ObjectID,
        masterApiKeyHint: MasterApiKey.getHint(masterApiKey),
      },
      props: {
        isRoot: true,
      },
    });

    if (updated === 0) {
      throw new BadDataException(
        "No master API key was made: this server's settings were not found. Restart OneUptime so it creates them, then try again.",
      );
    }

    ProjectMiddleware.forgetMasterApiKeyConfig();
    RealtimeAccessChanges.announce({
      kind: RealtimeAccessChangeKind.MasterApiKeyChanged,
    });

    return masterApiKey;
  }

  /*
   * Whether the server has a master API key, whether it is on, and which
   * key it is - when it was made, by whom, how it ends (#8903): what Admin
   * Dashboard > Settings > API Key shows in place of the key, which nothing
   * can read back. Never the key, nor its hash.
   */
  @CaptureSpan()
  public async getMasterApiKeyState(): Promise<MasterApiKeyState> {
    const config: Model | null = await this.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        masterApiKey: true,
        isMasterApiKeyEnabled: true,
        masterApiKeyCreatedAt: true,
        masterApiKeyCreatedByUserId: true,
        masterApiKeyHint: true,
      },
      props: {
        isRoot: true,
      },
    });

    const isSet: boolean = Boolean(config?.masterApiKey?.toString());

    return {
      isSet: isSet,
      isEnabled: Boolean(config?.isMasterApiKeyEnabled),
      createdAt:
        isSet && config?.masterApiKeyCreatedAt
          ? OneUptimeDate.fromString(config.masterApiKeyCreatedAt)
          : null,
      createdByName: isSet
        ? await this.getMasterApiKeyMakerName(
            config?.masterApiKeyCreatedByUserId,
          )
        : null,
      hint: (isSet && config?.masterApiKeyHint?.toString()) || null,
    };
  }

  /*
   * Who made the master API key, as the page names them: their name, or
   * their email when they have none. Null for nobody, and for a user who
   * was since deleted.
   */
  private async getMasterApiKeyMakerName(
    userId: ObjectID | null | undefined,
  ): Promise<string | null> {
    if (!userId) {
      return null;
    }

    const user: User | null = await UserService.findOneById({
      id: userId,
      select: {
        name: true,
        email: true,
      },
      props: {
        isRoot: true,
      },
    });

    return (
      user?.name?.toString().trim() || user?.email?.toString().trim() || null
    );
  }

  /*
   * Writes the products switched off for every project: one statement, no
   * hooks. The caller (ServerProducts) forgets its copy afterwards.
   */
  public async writeServerProducts(settings: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["serverProducts"] = settings;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
    });
  }

  /*
   * Writes where the server sends its people for help, as the settings page
   * saved it (HelpAndSupportServerSettings, which checked every value): one
   * statement, no hooks. The caller keeps its copy of what it wrote.
   */
  public async writeHelpAndSupport(settings: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["helpAndSupport"] = settings;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
    });
  }

  /*
   * Writes whether this OneUptime monitors itself, as Monitor This
   * OneUptime set it up (SelfMonitoringSetup): one statement, no hooks. The
   * App's services read it within a minute (SelfMonitoringWatcher).
   */
  public async writeSelfMonitoring(settings: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["selfMonitoring"] = settings;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
    });
  }

  /*
   * Seeds where the server sends its people for help from its configuration
   * (HelpAndSupportSeeding, #10938), checked as the page checks it: written
   * only while nothing is saved yet, in one statement that holds to it
   * (helpAndSupport IS NULL), so an admin's save - or another server's seed
   * - made a moment before is never overwritten. Whether it was written: no
   * when the settings were saved before, or the server's settings row is
   * not there yet (a new server's first start, which seeds it once the row
   * is made, UpdateGlobalConfigFromEnv).
   */
  public async seedHelpAndSupport(settings: JSONObject): Promise<boolean> {
    const data: PartialEntity<Model> = {};
    const expectedData: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["helpAndSupport"] = settings;
    (expectedData as Record<string, unknown>)["helpAndSupport"] = null;

    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      expectedData: expectedData,
    });
  }

  /*
   * Writes what admins chose on the setup checklist: one statement, no
   * hooks, updatedAt kept - a choice on a checklist, not a change of the
   * server's settings.
   */
  public async writeServerSetupChoices(choices: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["serverSetupChoices"] = choices;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Writes the last run of `npm run backup` (BackupScriptRun): one
   * statement, no hooks, updatedAt kept - what the server was told of its
   * backups, not a change of its settings.
   */
  public async writeBackupScriptLastRun(run: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["backupScriptLastRun"] = run;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Writes what the scheduled doctor last reported (HostChecksState): one
   * statement, no hooks, updatedAt kept - what the host and the cluster
   * said, not a change of the server's settings.
   */
  public async writeHostChecks(state: JSONObject): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["hostChecks"] = state;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Starts channels again at untested (ServerSendingStatus): their settings
   * were saved, and what the server remembers of their sends was learned
   * with the settings before. Never fails the save it follows.
   */
  public async forgetServerSendingHealthOf(
    channels: Array<ServerSendingHealthChannel>,
  ): Promise<void> {
    if (channels.length === 0) {
      return;
    }

    const config: Model | null = await this.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        serverSendingHealth: true,
      },
      props: {
        isRoot: true,
      },
    });

    const health: ServerSendingHealth = ServerSendingStatusUtil.readHealth(
      config?.serverSendingHealth,
    );

    let isChanged: boolean = false;

    for (const channel of channels) {
      if (health[channel]) {
        delete health[channel];
        isChanged = true;
      }
    }

    if (!isChanged) {
      return;
    }

    await this.writeServerSendingHealth(health);
  }

  /*
   * Writes what the server remembers of its own last sends: one statement,
   * no hooks - bookkeeping, not a change of the server's settings, so its
   * updatedAt stays as it was.
   */
  public async writeServerSendingHealth(
    health: ServerSendingHealth,
  ): Promise<void> {
    const data: PartialEntity<Model> = {};

    (data as Record<string, unknown>)["serverSendingHealth"] =
      health as unknown as JSONObject;

    await this.updateColumnsByIdWithoutHooks({
      id: ObjectID.getZeroObjectID(),
      data: data,
      skipUpdateDateColumn: true,
    });
  }

  /*
   * The columns only OneUptime itself reads, removed from what any other
   * caller selects or filters on:
   *
   *   - the branding columns: read back through the generic API, they would
   *     show values the enterprise module has decided not to apply;
   *   - the master API key: its hash, which no reader needs - the key is
   *     shown once, when it is made - and which, filtered on, would answer
   *     whether a guess is the key.
   */
  public dropRootOnlyColumnsFromRead(findBy: FindBy<Model>): FindBy<Model> {
    if (findBy.props.isRoot) {
      return findBy;
    }

    const without: <T>(value: T) => T = <T>(value: T): T => {
      if (!value || typeof value !== "object") {
        return value;
      }

      const copy: Record<string, unknown> = {
        ...(value as unknown as Record<string, unknown>),
      };

      for (const column of [
        ...ROOT_ONLY_BRANDING_COLUMNS,
        ...ROOT_ONLY_HELP_AND_SUPPORT_COLUMNS,
        ...ROOT_ONLY_MASTER_API_KEY_COLUMNS,
      ]) {
        delete copy[column as string];
      }

      return copy as unknown as T;
    };

    return {
      ...findBy,
      select: without(findBy.select),
      query: without(findBy.query),
    };
  }

  /*
   * The server's numbers for SMS (Admin Dashboard > Settings > Call and
   * SMS), refused when they are typed rather than when an alert goes out -
   * as a project's are (ProjectCallSMSConfigService).
   */
  private assertTwilioSmsNumbersAreValid(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    TwilioPhoneNumbers.assertListIsValid({
      title: "Twilio SMS Phone Numbers",
      text: (data as { twilioSmsPhoneNumbers?: unknown }).twilioSmsPhoneNumbers,
    });
  }

  /*
   * The voice the server's calls speak with (#10948) is one from
   * OneUptime's list (Types/Call/CallVoice), or none - left out, null or
   * empty - for the account's default voice: a voice the list does not hold
   * is refused, so a typo through the API says so. An empty one is stored
   * as none. Not one of the account's columns: it is chosen here even while
   * the GLOBAL_TWILIO_ environment variables set the account.
   */
  private assertTwilioCallVoiceIsValid(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    const columns: { twilioCallVoice?: unknown } = data as {
      twilioCallVoice?: unknown;
    };
    const value: unknown = columns.twilioCallVoice;
    const error: string | null = getCallVoiceError(value);

    if (error) {
      throw new BadDataException(error);
    }

    if (value !== undefined) {
      columns.twilioCallVoice = toStoredCallVoice(value);
    }
  }

  /*
   * Projects never choose the voice of their calls through OneUptime
   * Cloud's own Twilio account, which OneUptime pays for (#11065,
   * Types/Call/ProjectCallVoice): turning the switch on there is refused.
   * Off, or left out, is always taken - and calls read it as off there
   * whatever the row holds.
   */
  private assertProjectCallVoicesAreOffered(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    const value: unknown = (data as { letProjectsChooseCallVoice?: unknown })
      .letProjectsChooseCallVoice;

    if (value === true && IsBillingEnabled) {
      throw new BadDataException(PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE);
    }
  }

  /*
   * Allowing SMS and voice call delivery to unverified admin-added phone
   * numbers is only offered on self-hosted installations (never OneUptime
   * Cloud with shared Twilio gateways).
   */
  private assertUnverifiedAdminPhoneNotificationsOffered(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
    isBillingEnabled: boolean = IsBillingEnabled,
  ): void {
    const value: unknown = (
      data as { allowUnverifiedAdminPhoneNotifications?: unknown }
    ).allowUnverifiedAdminPhoneNotifications;

    if (value === true && isBillingEnabled) {
      throw new BadDataException(ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE);
    }
  }

  /*
   * What the server's Twilio account is used for (calls and SMS, SMS only
   * or calls only - Types/CallAndSMS/TwilioConfigUse) must be one of the
   * uses.
   */
  private assertTwilioUseIsValid(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    const error: string | null = TwilioConfigUses.getUseError(
      (data as { twilioUsedFor?: unknown }).twilioUsedFor,
    );

    if (error) {
      throw new BadDataException(error);
    }
  }

  /*
   * An update that changes what the server's Twilio account is used for,
   * or its number or SMS numbers, leaves an account that is set up - one
   * with an account SID - with the numbers that use takes, as a project's
   * config must have them (ProjectCallSMSConfigService, TwilioConfigWrite):
   * a number to make calls from unless it is used for SMS only, and SMS
   * numbers when it is. Without an account SID nothing goes through it, and
   * the numbers are not asked for. An update that changes none of them is
   * let through as it always was.
   */
  private async assertTwilioNumbersKeptForUse(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: TwilioAccountColumns = updateBy.data as TwilioAccountColumns;
    const written: TwilioUseAndNumbers = twilioUseAndNumbersOf(data);

    if (TwilioConfigWrite.getWrittenKeys(written).length === 0) {
      return;
    }

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      GLOBAL_TWILIO_CONFIG_USE_SELECT,
    );

    for (const row of rows) {
      const accountSid: unknown =
        data.twilioAccountSID !== undefined
          ? data.twilioAccountSID
          : row.twilioAccountSID;

      // No account: nothing goes through it, whatever its numbers.
      if (!accountSid || !String(accountSid).trim()) {
        continue;
      }

      const error: string | null = TwilioConfigWrite.getUpdateError({
        stored: twilioUseAndNumbersOf(row),
        written: written,
      });

      if (error) {
        throw new BadDataException(error);
      }
    }
  }

  /*
   * What the server sends its SMS and calls through (Twilio, or its own
   * gateway - Types/CallAndSMS/CallAndSmsProvider) must be one of the two.
   */
  private assertCallAndSmsProviderIsValid(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    const error: string | null = CallAndSmsProviders.getProviderError(
      (data as CallAndSmsGatewayColumns).callAndSmsProvider,
    );

    if (error) {
      throw new BadDataException(error);
    }
  }

  // Whether a write names any of the gateway's columns.
  private static touchesCallAndSmsGateway(
    data: CallAndSmsGatewayColumns,
  ): boolean {
    return (
      data.callAndSmsProvider !== undefined ||
      data.callAndSmsGatewayUrl !== undefined ||
      data.callAndSmsGatewaySecret !== undefined
    );
  }

  /*
   * The gateway's columns as a write gives them, made what they are stored
   * as. No provider (null) is the default, Twilio, as the NOT NULL column
   * starts with. The URL is a web address OneUptime may post to - on the
   * installation's private network too, where a gateway usually is, as a
   * custom channel's may be (SSRFProtection) - trimmed, and empty is none.
   * The secret is trimmed, and empty is none.
   */
  private async normalizeCallAndSmsGatewayColumns(
    data: CallAndSmsGatewayColumns,
  ): Promise<void> {
    if (data.callAndSmsProvider === null) {
      data.callAndSmsProvider = DEFAULT_CALL_AND_SMS_PROVIDER;
    }

    if (data.callAndSmsGatewayUrl !== undefined) {
      // Text, or a URL as a request's body can carry one.
      if (
        data.callAndSmsGatewayUrl !== null &&
        typeof data.callAndSmsGatewayUrl !== "string" &&
        !(data.callAndSmsGatewayUrl instanceof URL)
      ) {
        throw new BadDataException(
          `${CALL_AND_SMS_GATEWAY_URL_TITLE} must be a web address.`,
        );
      }

      const url: string = (data.callAndSmsGatewayUrl || "").toString().trim();

      if (url) {
        await SSRFProtection.validateWebhookTargetIsSafe(url, {
          allowPrivateNetworkTargets: true,
        });
      }

      data.callAndSmsGatewayUrl = url || null;
    }

    if (data.callAndSmsGatewaySecret !== undefined) {
      if (
        data.callAndSmsGatewaySecret !== null &&
        typeof data.callAndSmsGatewaySecret !== "string"
      ) {
        throw new BadDataException("Gateway Signing Secret must be text.");
      }

      data.callAndSmsGatewaySecret =
        (data.callAndSmsGatewaySecret || "").trim() || null;
    }
  }

  /*
   * What a row will hold once written must be a gateway the server can send
   * through: a URL whenever the server is set to send through the gateway,
   * and a signing secret whenever there is a URL - made here when there is
   * none, or when it is cleared, which is how an admin replaces it.
   */
  private static completeCallAndSmsGateway(
    data: CallAndSmsGatewayColumns,
    written: CallAndSmsGatewayColumns,
  ): void {
    if (
      CallAndSmsProviders.isGateway(written.callAndSmsProvider) &&
      !written.callAndSmsGatewayUrl
    ) {
      throw new BadDataException(
        `To send SMS and calls through your own gateway, add its ${CALL_AND_SMS_GATEWAY_URL_TITLE}.`,
      );
    }

    if (written.callAndSmsGatewayUrl && !written.callAndSmsGatewaySecret) {
      data.callAndSmsGatewaySecret = Service.generateCallAndSmsGatewaySecret();
    }
  }

  /*
   * An update that touches the SMS and call gateway leaves one the server
   * can send through, judged by what each row it writes will hold: the
   * write's values, and the stored ones it leaves. An update that touches
   * none of the three is let through as it always was.
   */
  private async prepareCallAndSmsGateway(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: CallAndSmsGatewayColumns =
      updateBy.data as CallAndSmsGatewayColumns;

    if (!Service.touchesCallAndSmsGateway(data)) {
      return;
    }

    await this.normalizeCallAndSmsGatewayColumns(data);

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        callAndSmsProvider: true,
        callAndSmsGatewayUrl: true,
        callAndSmsGatewaySecret: true,
      },
    );

    for (const row of rows) {
      Service.completeCallAndSmsGateway(data, {
        callAndSmsProvider:
          data.callAndSmsProvider !== undefined
            ? data.callAndSmsProvider
            : row.callAndSmsProvider,
        callAndSmsGatewayUrl:
          data.callAndSmsGatewayUrl !== undefined
            ? data.callAndSmsGatewayUrl
            : row.callAndSmsGatewayUrl,
        callAndSmsGatewaySecret:
          data.callAndSmsGatewaySecret !== undefined
            ? data.callAndSmsGatewaySecret
            : row.callAndSmsGatewaySecret,
      });
    }
  }

  /*
   * The same for a create, which has nothing stored to leave: the server's
   * row is made once, when the installation first starts, and one made
   * naming the gateway is held to what an update to it would be.
   */
  private async prepareCallAndSmsGatewayForCreate(
    createBy: CreateBy<Model>,
  ): Promise<void> {
    const data: CallAndSmsGatewayColumns =
      createBy.data as CallAndSmsGatewayColumns;

    if (!Service.touchesCallAndSmsGateway(data)) {
      return;
    }

    await this.normalizeCallAndSmsGatewayColumns(data);

    Service.completeCallAndSmsGateway(data, data);
  }

  private assertIndependentSmsAndCallProvidersValid(
    data: CreateBy<Model>["data"] | UpdateBy<Model>["data"],
  ): void {
    const record: Record<string, unknown> = data as unknown as Record<
      string,
      unknown
    >;

    const smsError: string | null =
      CallAndSmsProviderTypes.getProviderTypeError(record["smsProvider"], {
        fieldTitle: "SMS Provider",
        channel: TwilioMessageKind.SMS,
      });

    if (smsError) {
      throw new BadDataException(smsError);
    }

    const callError: string | null =
      CallAndSmsProviderTypes.getProviderTypeError(record["callProvider"], {
        fieldTitle: "Call Provider",
        channel: TwilioMessageKind.Call,
      });

    if (callError) {
      throw new BadDataException(callError);
    }
  }

  private static touchesIndependentSmsOrCallProvider(
    data: Record<string, unknown>,
  ): boolean {
    return (
      data["smsProvider"] !== undefined ||
      data["smsProviderConfig"] !== undefined ||
      data["smsProviderSecrets"] !== undefined ||
      data["callProvider"] !== undefined ||
      data["callProviderConfig"] !== undefined ||
      data["callProviderSecrets"] !== undefined
    );
  }

  private static async validateAndNormalizeGlobalChannelProvider(data: {
    channel: TwilioMessageKind;
    provider: CallAndSmsProviderType | null;
    existingConfig: unknown;
    existingSecrets: unknown;
    incomingConfig: unknown;
    incomingSecrets: unknown;
  }): Promise<{
    nextConfig?: JSONObject | null | undefined;
    nextSecrets?: string | null | undefined;
  }> {
    const provider: CallAndSmsProviderType | null = data.provider;
    let nextConfig: JSONObject | null | undefined = undefined;
    let nextSecrets: string | null | undefined = undefined;

    if (data.incomingConfig !== undefined) {
      nextConfig = mergeKeyedProviderConfig(
        data.existingConfig,
        data.incomingConfig,
        provider || undefined,
      );
    }

    if (data.incomingSecrets !== undefined) {
      const mergedSecretsObj: JSONObject = mergeKeyedProviderSecrets(
        data.existingSecrets,
        data.incomingSecrets,
        provider || undefined,
      );
      nextSecrets = stringifyProviderSecretsJSON(mergedSecretsObj);
    }

    if (
      provider &&
      provider !== CallAndSmsProviderType.Twilio &&
      (data.incomingConfig !== undefined || data.incomingSecrets !== undefined)
    ) {
      const effectiveConfigRaw: unknown =
        nextConfig !== undefined ? nextConfig : data.existingConfig;
      const effectiveSecretsRaw: unknown =
        nextSecrets !== undefined ? nextSecrets : data.existingSecrets;

      const bucketConfig: JSONObject = extractProviderBucket(
        effectiveConfigRaw,
        provider,
      );
      const bucketSecrets: JSONObject = extractProviderBucket(
        effectiveSecretsRaw,
        provider,
      );

      if (
        (provider === CallAndSmsProviderType.AwsEndUserMessaging ||
          provider === CallAndSmsProviderType.AmazonSns) &&
        bucketConfig["authenticationType"] === "Server IAM Role"
      ) {
        if (bucketConfig["accessKeyId"] !== undefined) {
          delete bucketConfig["accessKeyId"];
          nextConfig = mergeKeyedProviderConfig(
            effectiveConfigRaw,
            { [provider]: bucketConfig },
            provider,
          );
        }

        if (bucketSecrets["secretAccessKey"] !== undefined) {
          delete bucketSecrets["secretAccessKey"];
          const updatedSecretsObj: JSONObject = mergeKeyedProviderSecrets(
            effectiveSecretsRaw,
            { [provider]: { secretAccessKey: null } },
            provider,
          );
          nextSecrets = stringifyProviderSecretsJSON(updatedSecretsObj);
        }
      }

      if (
        provider === CallAndSmsProviderType.Gateway &&
        typeof bucketConfig["url"] === "string" &&
        bucketConfig["url"].trim() &&
        (!bucketSecrets["secret"] ||
          (typeof bucketSecrets["secret"] === "string" &&
            !bucketSecrets["secret"].trim()))
      ) {
        const generated: string = Service.generateCallAndSmsGatewaySecret();
        const updatedSecretsObj: JSONObject = mergeKeyedProviderSecrets(
          effectiveSecretsRaw,
          { [provider]: { secret: generated } },
          provider,
        );
        nextSecrets = stringifyProviderSecretsJSON(updatedSecretsObj);
      }

      const structuralError: string | null = validateProviderConfiguration({
        providerType: provider,
        config: bucketConfig,
        secrets: bucketSecrets,
        scope: "global",
        kind: data.channel,
        requireCredentials: false,
      });

      if (structuralError) {
        throw new BadDataException(structuralError);
      }

      const urls: Array<string> = extractProviderOutboundUrls(
        provider,
        bucketConfig,
      );

      for (const url of urls) {
        await SSRFProtection.validateWebhookTargetIsSafe(url, {
          allowPrivateNetworkTargets: true,
        });
      }

      const tcpTargets: Array<ProviderTcpTarget> = extractProviderTcpTargets(
        provider,
        bucketConfig,
      );

      for (const target of tcpTargets) {
        await SSRFProtection.validateWebhookTargetIsSafe(
          SSRFProtection.formatTcpTargetUrl(target.host, target.port),
          {
            allowPrivateNetworkTargets: true,
            allowedProtocols: ["tcp"],
            targetLabel: target.label,
          },
        );
      }
    }

    return { nextConfig, nextSecrets };
  }

  private async prepareIndependentSmsAndCallProviders(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    if (!Service.touchesIndependentSmsOrCallProvider(data)) {
      return;
    }

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        smsProvider: true,
        callProvider: true,
        smsProviderConfig: true,
        smsProviderSecrets: true,
        callProviderConfig: true,
        callProviderSecrets: true,
      },
    );

    const existing: Model | undefined = rows[0];

    const effectiveSmsProvider: CallAndSmsProviderType | null =
      data["smsProvider"] !== undefined
        ? CallAndSmsProviderTypes.isProviderType(data["smsProvider"])
          ? data["smsProvider"]
          : null
        : existing?.smsProvider || null;

    const effectiveCallProvider: CallAndSmsProviderType | null =
      data["callProvider"] !== undefined
        ? CallAndSmsProviderTypes.isProviderType(data["callProvider"])
          ? data["callProvider"]
          : null
        : existing?.callProvider || null;

    if (
      data["smsProvider"] !== undefined ||
      data["smsProviderConfig"] !== undefined ||
      data["smsProviderSecrets"] !== undefined
    ) {
      const smsRes: {
        nextConfig?: JSONObject | null | undefined;
        nextSecrets?: string | null | undefined;
      } = await Service.validateAndNormalizeGlobalChannelProvider({
        channel: TwilioMessageKind.SMS,
        provider: effectiveSmsProvider,
        existingConfig: existing?.smsProviderConfig,
        existingSecrets: existing?.smsProviderSecrets,
        incomingConfig: data["smsProviderConfig"],
        incomingSecrets: data["smsProviderSecrets"],
      });

      if (smsRes.nextConfig !== undefined) {
        data["smsProviderConfig"] = smsRes.nextConfig;
      }

      if (smsRes.nextSecrets !== undefined) {
        data["smsProviderSecrets"] = smsRes.nextSecrets;
      }
    }

    if (
      data["callProvider"] !== undefined ||
      data["callProviderConfig"] !== undefined ||
      data["callProviderSecrets"] !== undefined
    ) {
      const callRes: {
        nextConfig?: JSONObject | null | undefined;
        nextSecrets?: string | null | undefined;
      } = await Service.validateAndNormalizeGlobalChannelProvider({
        channel: TwilioMessageKind.Call,
        provider: effectiveCallProvider,
        existingConfig: existing?.callProviderConfig,
        existingSecrets: existing?.callProviderSecrets,
        incomingConfig: data["callProviderConfig"],
        incomingSecrets: data["callProviderSecrets"],
      });

      if (callRes.nextConfig !== undefined) {
        data["callProviderConfig"] = callRes.nextConfig;
      }

      if (callRes.nextSecrets !== undefined) {
        data["callProviderSecrets"] = callRes.nextSecrets;
      }
    }
  }

  private async prepareIndependentSmsAndCallProvidersForCreate(
    createBy: CreateBy<Model>,
  ): Promise<void> {
    const data: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;

    if (!Service.touchesIndependentSmsOrCallProvider(data)) {
      return;
    }

    const smsProvider: CallAndSmsProviderType | null =
      CallAndSmsProviderTypes.isProviderType(data["smsProvider"])
        ? data["smsProvider"]
        : null;
    const callProvider: CallAndSmsProviderType | null =
      CallAndSmsProviderTypes.isProviderType(data["callProvider"])
        ? data["callProvider"]
        : null;

    if (
      data["smsProviderConfig"] !== undefined ||
      data["smsProviderSecrets"] !== undefined
    ) {
      const smsRes: {
        nextConfig?: JSONObject | null | undefined;
        nextSecrets?: string | null | undefined;
      } = await Service.validateAndNormalizeGlobalChannelProvider({
        channel: TwilioMessageKind.SMS,
        provider: smsProvider,
        existingConfig: undefined,
        existingSecrets: undefined,
        incomingConfig: data["smsProviderConfig"],
        incomingSecrets: data["smsProviderSecrets"],
      });

      if (smsRes.nextConfig !== undefined) {
        data["smsProviderConfig"] = smsRes.nextConfig;
      }

      if (smsRes.nextSecrets !== undefined) {
        data["smsProviderSecrets"] = smsRes.nextSecrets;
      }
    }

    if (
      data["callProviderConfig"] !== undefined ||
      data["callProviderSecrets"] !== undefined
    ) {
      const callRes: {
        nextConfig?: JSONObject | null | undefined;
        nextSecrets?: string | null | undefined;
      } = await Service.validateAndNormalizeGlobalChannelProvider({
        channel: TwilioMessageKind.Call,
        provider: callProvider,
        existingConfig: undefined,
        existingSecrets: undefined,
        incomingConfig: data["callProviderConfig"],
        incomingSecrets: data["callProviderSecrets"],
      });

      if (callRes.nextConfig !== undefined) {
        data["callProviderConfig"] = callRes.nextConfig;
      }

      if (callRes.nextSecrets !== undefined) {
        data["callProviderSecrets"] = callRes.nextSecrets;
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    return {
      findBy: this.dropRootOnlyColumnsFromRead(findBy),
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    this.assertLicenseColumnsWrittenByRootOnly(createBy.data, createBy.props);
    this.assertBrandingColumnsWrittenByRootOnly(createBy.data, createBy.props);
    this.assertUpdateCheckColumnsWrittenByRootOnly(
      createBy.data,
      createBy.props,
    );
    this.assertMigratedVersionWrittenByRootOnly(createBy.data, createBy.props);
    this.assertSendingHealthWrittenByRootOnly(createBy.data, createBy.props);
    this.assertServerSetupChoicesWrittenByRootOnly(
      createBy.data,
      createBy.props,
    );
    this.assertBackupScriptRunWrittenByRootOnly(createBy.data, createBy.props);
    this.assertHostChecksWrittenByRootOnly(createBy.data, createBy.props);
    this.assertServerAlertStateWrittenByRootOnly(createBy.data, createBy.props);
    this.assertServerAlertDestinationsWrittenByRootOnly(
      createBy.data,
      createBy.props,
    );
    this.assertWorkspaceAppHealthWrittenByRootOnly(
      createBy.data,
      createBy.props,
    );
    this.assertServerProductsWrittenByRootOnly(createBy.data, createBy.props);
    this.assertHelpAndSupportWrittenByRootOnly(createBy.data, createBy.props);
    this.assertSelfMonitoringWrittenByRootOnly(createBy.data, createBy.props);
    this.assertMasterApiKeyWrittenByRootOnly(createBy.data, createBy.props);
    this.assertTwilioAccountNotSetByEnvironment(createBy.data, createBy.props);
    this.assertTwilioCallVoiceNotSetByEnvironment(
      createBy.data,
      createBy.props,
    );
    this.assertProjectCallVoicesNotSetByEnvironment(
      createBy.data,
      createBy.props,
    );
    this.assertEmailSettingsNotSetByEnvironment(createBy.data, createBy.props);
    await this.assertMasterApiKeyTurnOnIsConfirmed(
      createBy.data,
      createBy.props,
    );
    this.assertTwilioSmsNumbersAreValid(createBy.data);
    this.assertTwilioUseIsValid(createBy.data);
    this.assertTwilioCallVoiceIsValid(createBy.data);
    this.assertProjectCallVoicesAreOffered(createBy.data);
    this.assertUnverifiedAdminPhoneNotificationsOffered(createBy.data);
    this.assertCallAndSmsProviderIsValid(createBy.data);
    this.assertIndependentSmsAndCallProvidersValid(createBy.data);
    Service.assertSessionLengthsAreValid(createBy.data);
    Service.applyTelemetryIngestionBudgetRules(
      createBy.data as unknown as Record<string, unknown>,
    );
    Service.applyTelemetryRetentionLimitRules(
      createBy.data as unknown as Record<string, unknown>,
      {},
    );
    Service.applyLogRetentionRules(
      createBy.data as unknown as Record<string, unknown>,
    );
    Service.applyAmazonSesAuthenticationRules(
      createBy.data as unknown as Record<string, unknown>,
    );
    await this.prepareCallAndSmsGatewayForCreate(createBy);
    await this.prepareIndependentSmsAndCallProvidersForCreate(createBy);

    return {
      createBy,
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    this.assertLicenseColumnsWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertBrandingColumnsWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertUpdateCheckColumnsWrittenByRootOnly(
      updateBy.data,
      updateBy.props,
    );
    this.assertMigratedVersionWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertSendingHealthWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertServerSetupChoicesWrittenByRootOnly(
      updateBy.data,
      updateBy.props,
    );
    this.assertBackupScriptRunWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertHostChecksWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertServerAlertStateWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertServerAlertDestinationsWrittenByRootOnly(
      updateBy.data,
      updateBy.props,
    );
    this.assertWorkspaceAppHealthWrittenByRootOnly(
      updateBy.data,
      updateBy.props,
    );
    this.assertServerProductsWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertHelpAndSupportWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertSelfMonitoringWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertMasterApiKeyWrittenByRootOnly(updateBy.data, updateBy.props);
    this.assertTwilioAccountNotSetByEnvironment(updateBy.data, updateBy.props);
    this.assertTwilioCallVoiceNotSetByEnvironment(
      updateBy.data,
      updateBy.props,
    );
    this.assertProjectCallVoicesNotSetByEnvironment(
      updateBy.data,
      updateBy.props,
    );
    this.assertEmailSettingsNotSetByEnvironment(updateBy.data, updateBy.props);
    await this.assertEmailSettingsChangeIsConfirmed(updateBy);
    await this.assertMasterApiKeyTurnOnIsConfirmed(
      updateBy.data,
      updateBy.props,
    );
    await this.assertMasterAdminTwoFactorTurnOffIsConfirmed(updateBy);
    this.assertTwilioSmsNumbersAreValid(updateBy.data);
    this.assertTwilioUseIsValid(updateBy.data);
    this.assertTwilioCallVoiceIsValid(updateBy.data);
    this.assertProjectCallVoicesAreOffered(updateBy.data);
    this.assertUnverifiedAdminPhoneNotificationsOffered(updateBy.data);
    await this.assertTwilioNumbersKeptForUse(updateBy);
    this.assertCallAndSmsProviderIsValid(updateBy.data);
    this.assertIndependentSmsAndCallProvidersValid(updateBy.data);
    Service.assertSessionLengthsAreValid(updateBy.data);
    Service.applyTelemetryIngestionBudgetRules(
      updateBy.data as unknown as Record<string, unknown>,
    );
    Service.applyAmazonSesAuthenticationRules(
      updateBy.data as unknown as Record<string, unknown>,
    );
    await this.applyResolvedRecordRetentionLimitRulesOnUpdate(updateBy);
    await this.applyTelemetryRetentionLimitRulesOnUpdate(updateBy);
    Service.applyLogRetentionRules(
      updateBy.data as unknown as Record<string, unknown>,
    );
    await this.prepareCallAndSmsGateway(updateBy);
    await this.prepareIndependentSmsAndCallProviders(updateBy);

    if (updateBy.data.telegramWebhookSecretToken !== undefined) {
      const secret: unknown = updateBy.data.telegramWebhookSecretToken;

      if (
        secret !== null &&
        secret !== "" &&
        !TelegramVerificationToken.isWebhookSecretStrong(secret)
      ) {
        throw new BadDataException(
          "Telegram webhook secret token must be 32-100 characters and contain only letters, numbers, underscores, or hyphens.",
        );
      }

      if (typeof secret === "string") {
        updateBy.data.telegramWebhookSecretToken = secret.trim();
      }

      /*
       * Move every replica to a fresh shared generation before the write. A
       * request during the transaction may still read the currently committed
       * secret, but it cannot repopulate the generation used before rotation.
       * The success hook rotates once more after commit. If the write fails,
       * this generation simply continues to cache the still-valid old value.
       */
      await this.rotateTelegramWebhookSecretTokenGeneration();
    }

    const capacitySettingKeys: Array<keyof Model> = [
      "clickhouseCapacityNotificationEnabled",
      "clickhouseCapacityNotificationThresholdPercent",
      "clickhouseDataPruningEnabled",
      "clickhouseDataPruningThresholdPercent",
      "clickhouseDataPruningTargetPercent",
    ];

    const isCapacitySettingUpdate: boolean = capacitySettingKeys.some(
      (key: keyof Model): boolean => {
        return updateBy.data[key] !== undefined;
      },
    );

    if (!isCapacitySettingUpdate) {
      return {
        updateBy,
        carryForward: null,
      };
    }

    /*
     * GlobalConfig updates are partial. Load the current singleton values so
     * cross-field validation still compares the effective pruning threshold
     * and target when the request changes only one of them.
     */
    const currentConfig: Model | null =
      (
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          clickhouseCapacityNotificationThresholdPercent: true,
          clickhouseDataPruningThresholdPercent: true,
          clickhouseDataPruningTargetPercent: true,
        })
      )[0] || null;

    const normalizePercent: (value: unknown, fieldName: string) => number = (
      value: unknown,
      fieldName: string,
    ): number => {
      let normalizedValue: unknown = value;

      if (typeof normalizedValue === "string") {
        const trimmedValue: string = normalizedValue.trim();
        normalizedValue =
          trimmedValue === "" ? Number.NaN : Number(trimmedValue);
      }

      if (
        typeof normalizedValue !== "number" ||
        !Number.isFinite(normalizedValue) ||
        !Number.isInteger(normalizedValue) ||
        normalizedValue < 1 ||
        normalizedValue > 100
      ) {
        throw new BadDataException(
          `${fieldName} must be an integer between 1 and 100.`,
        );
      }

      return normalizedValue;
    };

    if (
      updateBy.data.clickhouseCapacityNotificationThresholdPercent !== undefined
    ) {
      updateBy.data.clickhouseCapacityNotificationThresholdPercent =
        normalizePercent(
          updateBy.data
            .clickhouseCapacityNotificationThresholdPercent as unknown,
          "ClickHouse capacity notification threshold",
        );
    }

    if (updateBy.data.clickhouseDataPruningThresholdPercent !== undefined) {
      updateBy.data.clickhouseDataPruningThresholdPercent = normalizePercent(
        updateBy.data.clickhouseDataPruningThresholdPercent as unknown,
        "ClickHouse data pruning threshold",
      );
    }

    if (updateBy.data.clickhouseDataPruningTargetPercent !== undefined) {
      updateBy.data.clickhouseDataPruningTargetPercent = normalizePercent(
        updateBy.data.clickhouseDataPruningTargetPercent as unknown,
        "ClickHouse data pruning target",
      );
    }

    const getEffectivePercent: (
      updatedValue: unknown,
      currentValue: number | undefined,
      defaultValue: number,
      fieldName: string,
    ) => number = (
      updatedValue: unknown,
      currentValue: number | undefined,
      defaultValue: number,
      fieldName: string,
    ): number => {
      const value: unknown =
        updatedValue !== undefined
          ? updatedValue
          : currentValue ?? defaultValue;

      return normalizePercent(value, fieldName);
    };

    getEffectivePercent(
      updateBy.data.clickhouseCapacityNotificationThresholdPercent,
      currentConfig?.clickhouseCapacityNotificationThresholdPercent,
      80,
      "ClickHouse capacity notification threshold",
    );

    const pruningThresholdPercent: number = getEffectivePercent(
      updateBy.data.clickhouseDataPruningThresholdPercent,
      currentConfig?.clickhouseDataPruningThresholdPercent,
      90,
      "ClickHouse data pruning threshold",
    );

    const pruningTargetPercent: number = getEffectivePercent(
      updateBy.data.clickhouseDataPruningTargetPercent,
      currentConfig?.clickhouseDataPruningTargetPercent,
      80,
      "ClickHouse data pruning target",
    );

    if (pruningTargetPercent >= pruningThresholdPercent) {
      throw new BadDataException(
        "ClickHouse data pruning target must be lower than the pruning threshold.",
      );
    }

    return {
      updateBy,
      carryForward: null,
    };
  }

  /*
   * Writing the server's Require SSO to Sign In on - turning it on, or saving
   * it on again - needs an SSO provider that signs people in to every
   * project that does not require SSO itself (Utils/SsoRequirementChanges):
   * checked once the caller has passed every permission check, under the
   * lock on the server's sign-in rules, held until the write is done
   * (onUpdateSuccess) - kept once more right before it, taken again and the
   * check run again should it be gone by then, and kept alive while it is
   * written (SsoRequirementChanges.beforeWrite).
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    /*
     * The settings a master admin saves, as they are before the save, so
     * OneUptime Health records the names of those it changes and who
     * changed them, never their values (#12800).
     */
    await InstanceChangeRecorder.rememberSettingsBefore({
      save: updateBy,
      read: async (select: Select<Model>): Promise<Model | null> => {
        return (
          (await this.findRowsAndHoldUpdateToThem(updateBy, select))[0] || null
        );
      },
    });

    await SsoRequirementChanges.beforeServerUpdate({ updateBy });

    // What the rule is now, so turning it off is told only when it was on.
    await SsoRequirementChanges.rememberServerRuleBefore(updateBy);

    await SsoRequirementChanges.beforeWrite(updateBy);
  }

  /*
   * An update that failed once it held the lock: it is given back - or, when
   * the database may still apply the write, kept until it would have
   * cancelled it (SsoRequirementChanges).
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

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    await SsoRequirementChanges.afterUpdate(onUpdate.updateBy);

    /*
     * The master API key turned on or off (#10330): recorded for whoever
     * runs the server, with who did it.
     */
    const masterApiKeySwitch: string | null =
      Service.getMasterApiKeySwitchLogLine(onUpdate.updateBy);

    if (masterApiKeySwitch) {
      logger.info(masterApiKeySwitch);
    }

    const updatedMasterApiKeyFields: {
      masterApiKey?: unknown;
      isMasterApiKeyEnabled?: unknown;
    } = onUpdate.updateBy.data as {
      masterApiKey?: unknown;
      isMasterApiKeyEnabled?: unknown;
    };

    if (
      updatedMasterApiKeyFields.masterApiKey !== undefined ||
      updatedMasterApiKeyFields.isMasterApiKeyEnabled !== undefined
    ) {
      ProjectMiddleware.forgetMasterApiKeyConfig();
      RealtimeAccessChanges.announce({
        kind: RealtimeAccessChangeKind.MasterApiKeyChanged,
      });
    }

    if (
      (onUpdate.updateBy.data as { requireSsoForLogin?: unknown })
        .requireSsoForLogin !== undefined
    ) {
      this.forgetRequireSsoForLogin();
    }

    /*
     * A default budget, the warning threshold or the reset changed: this
     * server's ingest reads them again at once, every other server within
     * TelemetryIngestionBudgetSettings' minute.
     */
    if (
      isTelemetryIngestionBudgetInstanceSettingTouched(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
      )
    ) {
      TelemetryIngestionBudgetSettings.clearInstanceCache();
    }

    if (
      isTelemetryRetentionServerLimitTouched(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
      )
    ) {
      TelemetryRetentionLimits.clearServerCache();
    }

    // Turned on or off: this server's next push reads the switch again.
    if (
      (onUpdate.updateBy.data as { disablePushNotifications?: unknown })
        .disablePushNotifications !== undefined
    ) {
      this.forgetPushNotificationsTurnedOff();
      OnCallReadinessService.clearCache();
    }

    // Turned on or off: this server's next sign-in page reads the switch again.
    if (
      (onUpdate.updateBy.data as { disableMagicLinkLogin?: unknown })
        .disableMagicLinkLogin !== undefined
    ) {
      this.forgetMagicLinkLoginTurnedOff();
    }

    await this.applyMasterAdminTwoFactorRequirementChange(onUpdate.updateBy);

    if (
      (
        onUpdate.updateBy.data as {
          allowUnverifiedAdminPhoneNotifications?: unknown;
        }
      ).allowUnverifiedAdminPhoneNotifications !== undefined
    ) {
      this.forgetAllowUnverifiedAdminPhoneNotifications();
      OnCallReadinessService.clearCache();
      const isAllowed: boolean = Boolean(
        (
          onUpdate.updateBy.data as {
            allowUnverifiedAdminPhoneNotifications?: unknown;
          }
        ).allowUnverifiedAdminPhoneNotifications,
      );
      logger.info(
        `GlobalConfig.allowUnverifiedAdminPhoneNotifications set to ${isAllowed} by ${
          onUpdate.updateBy.props.userId?.toString() || "system"
        }.`,
      );
    }

    /*
     * Turned on or off: every server reads the rule again at once, rather
     * than when its cached copy runs out a minute later. Turned on, the live
     * updates already open are asked again as their joins were, so a page
     * that no longer meets it stops hearing at once, as its API requests are
     * refused. That is told even when it was on already: turning it off
     * takes no lock, so it may have been turned off a moment before this
     * write landed. Turned off, people signed in with a password are let
     * back in at once on every server, not only on this one; saved off
     * again while off, nobody is told.
     */
    if (SsoRequirementChanges.takeWhetherServerRuleChanged(onUpdate.updateBy)) {
      RealtimeAccessChanges.announce({
        kind: RealtimeAccessChangeKind.SignInRulesChanged,
      });
    }

    if (
      (onUpdate.updateBy.data as { telegramWebhookSecretToken?: unknown })
        .telegramWebhookSecretToken !== undefined
    ) {
      await this.rotateTelegramWebhookSecretTokenGeneration();
    }

    if (Service.writesSessionLengths(onUpdate.updateBy.data)) {
      await this.applySessionLengthsChange();
    }

    /*
     * Notification provider credentials (SMTP, SendGrid, SES, Mailgun,
     * Postmark, Resend, Twilio, Meta WhatsApp, Telegram) changed: invalidate
     * Notification/Config's cached GlobalConfig row immediately in this
     * process and across all replicas via CacheGenerations (Redis + Pub/Sub).
     */
    if (isNotificationGlobalConfigTouched(onUpdate.updateBy.data)) {
      await NotificationGlobalConfigCacheGeneration.bump();
    }

    /*
     * A channel's settings saved - email, SMS and calls, push, WhatsApp,
     * Telegram: it starts again at untested, so a banner or health finding
     * about the old settings clears and the next send says how the new ones
     * do.
     */
    const savedChannels: Array<ServerSendingHealthChannel> = [
      ...ServerChannelSetup.getChannelsWrittenBy(onUpdate.updateBy.data),
      ...ServerChannelSetup.getExtendedChannelsWrittenBy(
        onUpdate.updateBy.data,
      ),
    ];

    if (savedChannels.length > 0) {
      try {
        await this.forgetServerSendingHealthOf(savedChannels);
      } catch (err) {
        logger.warn(
          "Could not start the saved channels again at untested after their settings were saved.",
        );
        logger.warn(err);
      }
    }

    // The settings a master admin changed, by name, for OneUptime Health (#12800).
    await InstanceChangeRecorder.recordSettingsSaved({
      save: onUpdate.updateBy,
      writtenRowIds: updatedItemIds,
      read: async (
        rowId: ObjectID,
        select: Select<Model>,
      ): Promise<Model | null> => {
        return await this.findOneById({
          id: rowId,
          select: select,
          props: { isRoot: true },
          useReadReplica: false,
        });
      },
    });

    return onUpdate;
  }
}

export default new Service();
