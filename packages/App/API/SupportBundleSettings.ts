import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import Select from "Common/Server/Types/Database/Select";
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import { CallAndSmsProvider } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import { TwilioConfigUse } from "Common/Types/CallAndSMS/TwilioConfigUse";
import AmazonSesAuthenticationType from "Common/Types/Email/AmazonSesAuthenticationType";
import MailTransportType from "Common/Types/Email/MailTransportType";
import MailgunRegion from "Common/Types/Email/MailgunRegion";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * THE ADMIN DASHBOARD'S SETTINGS, AS THE SUPPORT BUNDLE SAYS THEM (#12796).
 *
 * Only the settings named here, and only switches, kinds and numbers:
 * never an address, a name, a key or a secret. A switch is said only as
 * true or false and a number only as a number, so neither can carry text.
 * A kind is said only when it is one of its kind's values - anything else
 * is "unrecognized" - so no text a setting holds is ever copied. Only
 * these columns are read, so no secret is even decrypted.
 *
 * What a setting holds that is not here (an SMTP host, a Twilio number, a
 * provider's key) stays out: support asks for it when it matters, and the
 * operator decides what to share.
 */

type SettingName = keyof GlobalConfig & string;

export const SUPPORT_BUNDLE_SETTING_SWITCHES: ReadonlyArray<SettingName> = [
  // Sign-in and sign-up.
  "disableSignup",
  "requireSsoForLogin",
  "disableMagicLinkLogin",
  "requireTwoFactorAuthForMasterAdmins",
  "disableUserProjectCreation",
  "suggestServerAccountsWhenInviting",
  "useSeparateSsoSessionLengths",
  "isMasterApiKeyEnabled",
  // Notifications.
  "disablePushNotifications",
  "isSMTPSecure",
  "letProjectsChooseCallVoice",
  "telegramPollForUpdates",
  "isServerAlertPushOn",
  "allowUnverifiedAdminPhoneNotifications",
  // The license.
  "enterpriseLicenseIsEvaluation",
  // OneUptime Health's notifications and ClickHouse pruning.
  "clickhouseCapacityNotificationEnabled",
  "clickhouseDataPruningEnabled",
  "redisMemoryNotificationEnabled",
  "redisConnectionNotificationEnabled",
  "redisKeyEvictionNotificationEnabled",
  "redisPersistenceFailureNotificationEnabled",
  "postgresStorageNotificationEnabled",
  "postgresConnectionNotificationEnabled",
  "postgresWraparoundNotificationEnabled",
  "postgresReplicationSlotNotificationEnabled",
  // Feedback.
  "disableProductFeedback",
  "keepDocsFeedback",
];

// Each kind, with every value it may be said as.
export const SUPPORT_BUNDLE_SETTING_KINDS: Readonly<
  Partial<Record<SettingName, ReadonlyArray<string>>>
> = {
  emailServerType: Object.values(EmailServerType),
  smtpTransportType: Object.values(MailTransportType),
  smtpAuthType: Object.values(SMTPAuthenticationType),
  smtpOAuthProviderType: Object.values(OAuthProviderType),
  amazonSesAuthenticationType: Object.values(AmazonSesAuthenticationType),
  mailgunRegion: Object.values(MailgunRegion),
  callAndSmsProvider: Object.values(CallAndSmsProvider),
  twilioUsedFor: Object.values(TwilioConfigUse),
};

export const SUPPORT_BUNDLE_SETTING_NUMBERS: ReadonlyArray<SettingName> = [
  // Sessions, in minutes.
  "sessionLengthInMinutes",
  "sessionIdleTimeoutInMinutes",
  "ssoSessionLengthInMinutes",
  "ssoSessionIdleTimeoutInMinutes",
  // The license.
  "enterpriseLicenseUserLimit",
  "enterpriseLicenseCurrentUserCount",
  "enterpriseLicenseExpiryReminderDays",
  // How long data is kept, in days.
  "monitorLogRetentionInDays",
  "monitorMetricRetentionInDays",
  "telemetryUsageRetentionInDays",
  "maxIncidentRetentionInDays",
  "maxAlertRetentionInDays",
  "defaultIncidentRetentionInDays",
  "defaultAlertRetentionInDays",
  "maxTelemetryRetentionInDays",
  "defaultTelemetryRetentionInDays",
  "notificationLogRetentionInDays",
  "runLogRetentionInDays",
  "aiHistoryRetentionInDays",
  "fullCheckRetentionInDays",
  "monitorStatusHistoryRetentionInDays",
  // OneUptime Health's thresholds and limits.
  "clickhouseCapacityNotificationThresholdPercent",
  "clickhouseDataPruningThresholdPercent",
  "clickhouseDataPruningTargetPercent",
  "redisMemoryNotificationThresholdPercent",
  "redisConnectionNotificationThresholdPercent",
  "postgresStorageLimitInGb",
  "postgresStorageNotificationThresholdPercent",
  "postgresConnectionNotificationThresholdPercent",
  "postgresWraparoundNotificationThresholdPercent",
  "postgresRetainedWalLimitInGb",
  // Telemetry ingestion budgets and rate limits.
  "totalDailyIngestionBudgetInGB",
  "totalIngestionRateLimitInMBPerSecond",
  "logsDailyIngestionBudgetInGB",
  "tracesDailyIngestionBudgetInGB",
  "metricsDailyIngestionBudgetInGB",
  "profilesDailyIngestionBudgetInGB",
  "securityEventsDailyIngestionBudgetInGB",
  "logsIngestionRateLimitInMBPerSecond",
  "tracesIngestionRateLimitInMBPerSecond",
  "metricsIngestionRateLimitInMBPerSecond",
  "profilesIngestionRateLimitInMBPerSecond",
  "securityEventsIngestionRateLimitInMBPerSecond",
  "telemetryIngestionBudgetWarningPercent",
];

// A kind's value that is none of its kind's.
export const UNRECOGNIZED_SETTING_KIND: string = "unrecognized";

const NUMBER_PATTERN: RegExp = /^-?\d+(\.\d+)?$/;

const readNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  // A decimal column can come back as its text.
  const number: number =
    typeof value === "string" && NUMBER_PATTERN.test(value.trim())
      ? Number(value.trim())
      : (value as number);

  return typeof number === "number" && Number.isFinite(number) ? number : null;
};

/*
 * The settings as the support bundle says them: null for one not set.
 * Pure, for the tests.
 */
export function summarizeSupportBundleSettings(
  config: GlobalConfig | null,
): JSONObject {
  const read: (name: SettingName) => unknown = (name: SettingName): unknown => {
    return config ? (config as unknown as Record<string, unknown>)[name] : null;
  };

  const switches: JSONObject = {};
  const kinds: JSONObject = {};
  const numbers: JSONObject = {};

  for (const name of SUPPORT_BUNDLE_SETTING_SWITCHES) {
    const value: unknown = read(name);

    switches[name] = typeof value === "boolean" ? value : null;
  }

  for (const [name, values] of Object.entries(SUPPORT_BUNDLE_SETTING_KINDS)) {
    const value: unknown = read(name as SettingName);

    if (value === null || value === undefined || value === "") {
      kinds[name] = null;
    } else {
      kinds[name] = (values || []).includes(value as string)
        ? (value as string)
        : UNRECOGNIZED_SETTING_KIND;
    }
  }

  for (const name of SUPPORT_BUNDLE_SETTING_NUMBERS) {
    numbers[name] = readNumber(read(name));
  }

  return { switches, kinds, numbers };
}

// Every setting the bundle says, and no other column.
export const SUPPORT_BUNDLE_SETTING_NAMES: ReadonlyArray<SettingName> = [
  ...SUPPORT_BUNDLE_SETTING_SWITCHES,
  ...(Object.keys(SUPPORT_BUNDLE_SETTING_KINDS) as Array<SettingName>),
  ...SUPPORT_BUNDLE_SETTING_NUMBERS,
];

export async function getSupportBundleSettings(): Promise<JSONObject> {
  const select: Record<string, boolean> = {};

  for (const name of SUPPORT_BUNDLE_SETTING_NAMES) {
    select[name] = true;
  }

  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: select as Select<GlobalConfig>,
    props: { isRoot: true },
  });

  return summarizeSupportBundleSettings(config);
}
