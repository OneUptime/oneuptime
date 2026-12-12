import crypto from "crypto";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import { recordProviderReport } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { parseProviderSecretsJSON } from "Common/Types/CallAndSMS/ProviderSecretMerge";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import { getGlobalChannelProviderConfig } from "../../Config";
import ProviderHttpClient from "../../Utils/ProviderHttpClient";
import { getProviderConfigOfAccount } from "../../Utils/StatusCallbackProviderConfig";
import { writeSmsProviderReport } from "../../Utils/ProviderReportWrite";

const AWS_SNS_HOST_PATTERN: RegExp =
  /^sns\.[a-z]{2}(?:-gov)?-[a-z]{2,12}-[0-9]{1,2}\.amazonaws\.com(?:\.cn)?$/i;

export function isValidAwsSnsSubscribeUrl(rawUrl: string): boolean {
  try {
    const parsed: globalThis.URL = new globalThis.URL(rawUrl);
    return (
      parsed.protocol === "https:" && AWS_SNS_HOST_PATTERN.test(parsed.hostname)
    );
  } catch {
    return false;
  }
}

export function mapAwsSmsEventToStatus(
  eventType: string | undefined,
): SmsStatus | null {
  switch ((eventType || "").trim().toUpperCase()) {
    case "TEXT_DELIVERED":
    case "SUCCESS":
      return SmsStatus.Delivered;
    case "TEXT_UNREACHABLE":
    case "TEXT_BLOCKED":
    case "TEXT_CARRIER_BLOCKED":
    case "TEXT_CARRIER_UNREACHABLE":
    case "TEXT_SPAM":
    case "TEXT_TTL_EXPIRED":
    case "TEXT_INVALID":
    case "TEXT_INVALID_MESSAGE":
    case "TEXT_PROTECT_BLOCKED":
      return SmsStatus.Undelivered;
    case "TEXT_UNKNOWN":
    case "FAILURE":
    case "FAILED":
      return SmsStatus.Failed;
    case "TEXT_QUEUED":
    case "TEXT_SENT":
    case "TEXT_PENDING":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

function timingSafeEquals(a: string, b: string): boolean {
  const bufA: Buffer = Buffer.from(a, "utf8");
  const bufB: Buffer = Buffer.from(b, "utf8");

  if (bufA.length !== bufB.length || bufA.length === 0) {
    return false;
  }

  return crypto.timingSafeEqual(bufA, bufB);
}

export async function verifyAwsWebhookToken(token: string): Promise<boolean> {
  return (await findAwsWebhookTokenAccount(token)) !== null;
}

export interface AwsWebhookAuthMatch {
  account: NotificationProviderConfig;
  projectId?: string | undefined;
}

export async function findAwsWebhookTokenMatches(
  token: string,
): Promise<Array<AwsWebhookAuthMatch>> {
  const cleanToken: string = (token || "").trim();

  if (!cleanToken) {
    return [];
  }

  const candidateTokens: Array<{
    token: string;
    account: NotificationProviderConfig;
    projectId?: string | undefined;
  }> = [];

  const globalSms: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(TwilioMessageKind.SMS);

  if (
    globalSms?.providerType === CallAndSmsProviderType.AwsEndUserMessaging &&
    typeof globalSms.providerSecrets?.["webhookVerifyToken"] === "string" &&
    globalSms.providerSecrets["webhookVerifyToken"].trim()
  ) {
    candidateTokens.push({
      token: globalSms.providerSecrets["webhookVerifyToken"].trim(),
      account: NotificationProviderConfig.Global,
    });
  }

  const projectConfigs: Array<ProjectCallSMSConfig> =
    await ProjectCallSMSConfigService.findBy({
      query: {
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
      },
      select: {
        projectId: true,
        providerSecrets: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

  for (const cfg of projectConfigs) {
    const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
    const t: unknown = parsed["webhookVerifyToken"];

    if (typeof t === "string" && t.trim()) {
      candidateTokens.push({
        token: t.trim(),
        account: NotificationProviderConfig.Project,
        projectId: cfg.projectId?.toString(),
      });
    }
  }

  const matches: Array<AwsWebhookAuthMatch> = [];

  for (const expected of candidateTokens) {
    if (timingSafeEquals(cleanToken, expected.token)) {
      matches.push({
        account: expected.account,
        projectId: expected.projectId,
      });
    }
  }

  return matches;
}

/*
 * The account whose SNS subscription an event came in on, by the
 * webhookVerifyToken in its address: the installation's own AWS End User
 * Messaging config, or a project's. Null when no config has the token.
 */
export async function findAwsWebhookTokenAccount(
  token: string,
): Promise<NotificationProviderConfig | null> {
  const matches: Array<AwsWebhookAuthMatch> =
    await findAwsWebhookTokenMatches(token);
  return matches[0]?.account ?? null;
}

function resolveAuthorizedAwsAccount(
  matches: Array<AwsWebhookAuthMatch>,
  targetProjectId?: string | undefined,
): NotificationProviderConfig | null {
  if (targetProjectId) {
    const projectMatch: AwsWebhookAuthMatch | undefined = matches.find(
      (match: AwsWebhookAuthMatch): boolean => {
        return (
          match.account === NotificationProviderConfig.Project &&
          match.projectId === targetProjectId
        );
      },
    );

    if (projectMatch) {
      return projectMatch.account;
    }
  }

  const globalMatch: AwsWebhookAuthMatch | undefined = matches.find(
    (match: AwsWebhookAuthMatch): boolean => {
      return match.account === NotificationProviderConfig.Global;
    },
  );

  return globalMatch ? globalMatch.account : null;
}

export async function processAwsSmsStatusCallback(data: {
  token: string;
  body: JSONObject;
}): Promise<{ statusCode: number; message: string }> {
  // The account(s) whose SNS topic the event came in on.
  const authMatches: Array<AwsWebhookAuthMatch> =
    await findAwsWebhookTokenMatches(data.token);

  if (authMatches.length === 0) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const envelopeType: string =
    typeof data.body["Type"] === "string" ? data.body["Type"] : "";

  // Handle AWS SNS SubscriptionConfirmation handshake safely.
  if (envelopeType === "SubscriptionConfirmation") {
    const subscribeUrl: string =
      typeof data.body["SubscribeURL"] === "string"
        ? data.body["SubscribeURL"].trim()
        : "";

    if (!isValidAwsSnsSubscribeUrl(subscribeUrl)) {
      return { statusCode: 400, message: "Invalid SNS SubscribeURL" };
    }

    await ProviderHttpClient.request({
      providerName: "AWS SNS Confirmation",
      mode: "public",
      url: subscribeUrl,
      method: "GET",
      maxAttempts: 2,
    });

    return { statusCode: 200, message: "Confirmed" };
  }

  // Unwrap SNS Notification Message JSON or read direct event payload.
  let eventPayload: JSONObject = data.body;

  if (
    envelopeType === "Notification" &&
    typeof data.body["Message"] === "string"
  ) {
    try {
      eventPayload = JSON.parse(data.body["Message"]) as JSONObject;
    } catch {
      return { statusCode: 200, message: "OK" };
    }
  }

  const eventType: string =
    typeof eventPayload["eventType"] === "string"
      ? eventPayload["eventType"]
      : typeof eventPayload["status"] === "string"
        ? eventPayload["status"]
        : "";
  const nextStatus: SmsStatus | null = mapAwsSmsEventToStatus(eventType);

  if (!nextStatus) {
    return { statusCode: 200, message: "OK" };
  }

  const messageId: string =
    typeof eventPayload["messageId"] === "string"
      ? eventPayload["messageId"].trim()
      : "";
  const contextObj: JSONObject | undefined =
    eventPayload["context"] && typeof eventPayload["context"] === "object"
      ? (eventPayload["context"] as JSONObject)
      : undefined;
  const logIdFromContext: string =
    contextObj && typeof contextObj["oneuptimeSmsLogId"] === "string"
      ? contextObj["oneuptimeSmsLogId"].trim()
      : "";

  let smsLog: SmsLog | null = null;

  if (logIdFromContext) {
    try {
      smsLog = await SmsLogService.findOneById({
        id: new ObjectID(logIdFromContext),
        select: {
          _id: true,
          projectId: true,
          providerType: true,
          status: true,
          userOnCallLogTimelineId: true,
          createdAt: true,
        },
        props: { isRoot: true },
      });
    } catch {
      smsLog = null;
    }
  }

  if (!smsLog && messageId) {
    smsLog = await SmsLogService.findOneBy({
      query: {
        providerMessageId: messageId,
      },
      select: {
        _id: true,
        projectId: true,
        providerType: true,
        status: true,
        userOnCallLogTimelineId: true,
        createdAt: true,
      },
      props: { isRoot: true },
    });
  }

  if (!smsLog || !smsLog.id) {
    return { statusCode: 200, message: "OK" };
  }

  if (
    smsLog.providerType &&
    smsLog.providerType !== CallAndSmsProviderType.AwsEndUserMessaging
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const account: NotificationProviderConfig | null =
    resolveAuthorizedAwsAccount(authMatches, smsLog.projectId?.toString());

  if (!account) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const carrierDesc: string =
    typeof eventPayload["messageStatusDescription"] === "string"
      ? eventPayload["messageStatusDescription"].trim()
      : "";
  const statusMessage: string = carrierDesc
    ? `AWS End User Messaging: ${eventType} (${carrierDesc}).`
    : `AWS End User Messaging reported SMS status: ${eventType}.`;

  // The final status this report moved the log into, counted once.
  const deliveryStatus: NotificationDeliveryStatus | null =
    await writeSmsProviderReport({
      smsLog: smsLog,
      status: nextStatus,
      statusMessage: statusMessage,
    });

  if (deliveryStatus) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.SMS,
      provider: NotificationDeliveryProvider.AwsEndUserMessaging,
      providerConfig: getProviderConfigOfAccount(account),
      isOnCallPage: Boolean(smsLog.userOnCallLogTimelineId),
      status: deliveryStatus,
      timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
        smsLog.createdAt,
      ),
      projectId: smsLog.projectId,
    });
  }

  if (smsLog.userOnCallLogTimelineId) {
    if (nextStatus === SmsStatus.Delivered) {
      await recordProviderReport({
        userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
        status: UserNotificationStatus.Sent,
        statusMessage,
      });
    } else if (
      nextStatus === SmsStatus.Undelivered ||
      nextStatus === SmsStatus.Failed
    ) {
      await recordProviderReport({
        userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
        status: UserNotificationStatus.Error,
        statusMessage,
      });
    }
  }

  return { statusCode: 200, message: "OK" };
}
