import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import { recordProviderReport } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallStatus, {
  isCallStatusBeforeAnOutcome,
} from "Common/Types/Call/CallStatus";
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
import { isStatusCallbackTokenValid } from "../../Utils/StatusCallbackToken";
import { loadPlivoAnswerXml } from "./PlivoOutboundCallProvider";
import { verifyPlivoV3Signature } from "./PlivoWebhookSignature";
import { getProviderConfigOfCallback } from "../../Utils/StatusCallbackProviderConfig";

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

const FALLBACK_PLIVO_XML: string =
  '<?xml version="1.0" encoding="UTF-8"?><Response><Speak>OneUptime alert notification.</Speak><Hangup/></Response>';

export function mapPlivoSmsStatus(raw: string | undefined): SmsStatus | null {
  switch ((raw || "").trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "undelivered":
    case "rejected":
      return SmsStatus.Undelivered;
    case "failed":
      return SmsStatus.Failed;
    case "queued":
    case "sent":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

export function mapPlivoCallStatus(data: {
  callStatus?: string | undefined;
  machine?: string | undefined;
}): {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
} | null {
  if ((data.machine || "").trim().toLowerCase() === "true") {
    return {
      callStatus: CallStatus.Voicemail,
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
      notificationStatus: UserNotificationStatus.NotAnswered,
    };
  }

  switch ((data.callStatus || "").trim().toLowerCase()) {
    case "completed":
    case "in-progress":
    case "answered":
      return {
        callStatus: CallStatus.Success,
        deliveryStatus: NotificationDeliveryStatus.Answered,
        notificationStatus: UserNotificationStatus.Sent,
      };
    case "no-answer":
    case "timeout":
      return {
        callStatus: CallStatus.MissedCall,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "busy":
      return {
        callStatus: CallStatus.Busy,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "failed":
    case "cancel":
    case "canceled":
      return {
        callStatus: CallStatus.Error,
        deliveryStatus: NotificationDeliveryStatus.Failed,
        notificationStatus: UserNotificationStatus.Error,
      };
    default:
      return null;
  }
}

async function getCandidatePlivoAuthTokens(data: {
  projectId?: ObjectID | undefined;
  kind: TwilioMessageKind;
}): Promise<Array<string>> {
  const tokens: Array<string> = [];

  const globalCfg: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(data.kind);

  if (
    globalCfg?.providerType === CallAndSmsProviderType.Plivo &&
    typeof globalCfg.providerSecrets?.["authToken"] === "string" &&
    globalCfg.providerSecrets["authToken"].trim()
  ) {
    tokens.push(globalCfg.providerSecrets["authToken"].trim());
  }

  if (data.projectId) {
    const projectConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: {
          projectId: data.projectId,
          providerType: CallAndSmsProviderType.Plivo,
        },
        select: { providerSecrets: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    for (const cfg of projectConfigs) {
      const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
      if (
        typeof parsed["authToken"] === "string" &&
        parsed["authToken"].trim()
      ) {
        tokens.push(parsed["authToken"].trim());
      }
    }
  }

  return tokens;
}

function verifyAgainstAnyToken(data: {
  url: string;
  nonce: string | undefined;
  signatureHeader: string | undefined;
  body: JSONObject;
  candidateTokens: ReadonlyArray<string>;
}): boolean {
  if (data.candidateTokens.length === 0) {
    return true;
  }

  for (const authToken of data.candidateTokens) {
    if (
      verifyPlivoV3Signature({
        method: "POST",
        url: data.url,
        nonce: data.nonce,
        signatureHeader: data.signatureHeader,
        authToken,
        params: data.body,
      })
    ) {
      return true;
    }
  }

  return false;
}

export async function processPlivoAnswerWebhook(data: {
  callLogIdRaw: string;
  token: string;
}): Promise<{ statusCode: number; xml: string }> {
  let callLogId: ObjectID;

  try {
    callLogId = new ObjectID(data.callLogIdRaw);
  } catch {
    return { statusCode: 403, xml: "Forbidden" };
  }

  const callLog: CallLog | null = await CallLogService.findOneById({
    id: callLogId,
    select: {
      _id: true,
      statusCallbackToken: true,
    },
    props: { isRoot: true },
  });

  if (
    !callLog ||
    !callLog.statusCallbackToken ||
    !isStatusCallbackTokenValid(callLog.statusCallbackToken, data.token)
  ) {
    return { statusCode: 403, xml: "Forbidden" };
  }

  const cachedXml: string | null = await loadPlivoAnswerXml(
    callLogId.toString(),
  );
  return {
    statusCode: 200,
    xml: cachedXml || FALLBACK_PLIVO_XML,
  };
}

export async function processPlivoSmsStatusCallback(data: {
  smsLogIdRaw: string;
  token: string;
  fullUrl: string;
  body: JSONObject;
  signatureHeader?: string | undefined;
  nonce?: string | undefined;
  query?: unknown;
}): Promise<{ statusCode: number; message: string }> {
  let smsLogId: ObjectID;

  try {
    smsLogId = new ObjectID(data.smsLogIdRaw);
  } catch {
    return { statusCode: 200, message: "OK" };
  }

  const smsLog: SmsLog | null = await SmsLogService.findOneById({
    id: smsLogId,
    select: {
      _id: true,
      projectId: true,
      status: true,
      statusCallbackToken: true,
      userOnCallLogTimelineId: true,
      createdAt: true,
    },
    props: { isRoot: true },
  });

  if (!smsLog) {
    return { statusCode: 200, message: "OK" };
  }

  if (
    !smsLog.statusCallbackToken ||
    !isStatusCallbackTokenValid(smsLog.statusCallbackToken, data.token)
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const tokens: Array<string> = await getCandidatePlivoAuthTokens({
    projectId: smsLog.projectId,
    kind: TwilioMessageKind.SMS,
  });

  if (
    !verifyAgainstAnyToken({
      url: data.fullUrl,
      nonce: data.nonce,
      signatureHeader: data.signatureHeader,
      body: data.body,
      candidateTokens: tokens,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const rawStatus: string = String(
    data.body["Status"] || data.body["status"] || "",
  );
  const nextStatus: SmsStatus | null = mapPlivoSmsStatus(rawStatus);

  if (!nextStatus) {
    return { statusCode: 200, message: "OK" };
  }

  if (
    smsLog.status &&
    FINAL_SMS_STATUSES.includes(smsLog.status) &&
    !FINAL_SMS_STATUSES.includes(nextStatus)
  ) {
    return { statusCode: 200, message: "OK" };
  }

  const errCode: string | undefined =
    typeof data.body["ErrorCode"] === "string" && data.body["ErrorCode"].trim()
      ? data.body["ErrorCode"].trim()
      : undefined;
  const statusMessage: string = `Plivo reported SMS status: ${rawStatus}${errCode ? ` (code ${errCode})` : ""}.`;

  await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
    id: smsLogId,
    data: {
      status: nextStatus,
      statusMessage,
      ...(errCode ? { errorCode: errCode } : {}),
    },
    expectedData: {
      status: smsLog.status!,
    },
  });

  if (FINAL_SMS_STATUSES.includes(nextStatus)) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.SMS,
      provider: NotificationDeliveryProvider.Plivo,
      providerConfig: getProviderConfigOfCallback(data.query),
      isOnCallPage: Boolean(smsLog.userOnCallLogTimelineId),
      status:
        nextStatus === SmsStatus.Delivered
          ? NotificationDeliveryStatus.Delivered
          : nextStatus === SmsStatus.Undelivered
            ? NotificationDeliveryStatus.Undelivered
            : NotificationDeliveryStatus.Failed,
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

export async function processPlivoCallStatusCallback(data: {
  callLogIdRaw: string;
  token: string;
  fullUrl: string;
  body: JSONObject;
  signatureHeader?: string | undefined;
  nonce?: string | undefined;
  query?: unknown;
}): Promise<{ statusCode: number; message: string }> {
  let callLogId: ObjectID;

  try {
    callLogId = new ObjectID(data.callLogIdRaw);
  } catch {
    return { statusCode: 200, message: "OK" };
  }

  const callLog: CallLog | null = await CallLogService.findOneById({
    id: callLogId,
    select: {
      _id: true,
      projectId: true,
      status: true,
      statusCallbackToken: true,
      userOnCallLogTimelineId: true,
      createdAt: true,
    },
    props: { isRoot: true },
  });

  if (!callLog) {
    return { statusCode: 200, message: "OK" };
  }

  if (
    !callLog.statusCallbackToken ||
    !isStatusCallbackTokenValid(callLog.statusCallbackToken, data.token)
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const tokens: Array<string> = await getCandidatePlivoAuthTokens({
    projectId: callLog.projectId,
    kind: TwilioMessageKind.Call,
  });

  if (
    !verifyAgainstAnyToken({
      url: data.fullUrl,
      nonce: data.nonce,
      signatureHeader: data.signatureHeader,
      body: data.body,
      candidateTokens: tokens,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const mapped: {
    callStatus: CallStatus;
    deliveryStatus: NotificationDeliveryStatus;
    notificationStatus: UserNotificationStatus;
  } | null = mapPlivoCallStatus({
    callStatus:
      typeof data.body["CallStatus"] === "string"
        ? data.body["CallStatus"]
        : undefined,
    machine:
      typeof data.body["Machine"] === "string"
        ? data.body["Machine"]
        : undefined,
  });

  if (!mapped) {
    return { statusCode: 200, message: "OK" };
  }

  if (callLog.status && !isCallStatusBeforeAnOutcome(callLog.status)) {
    return { statusCode: 200, message: "OK" };
  }

  const statusMessage: string = `Plivo reported call status: ${mapped.callStatus}.`;

  await CallLogService.compareAndSetColumnsByIdWithoutHooks({
    id: callLogId,
    data: {
      status: mapped.callStatus,
      statusMessage,
    },
    expectedData: {
      status: callLog.status!,
    },
  });

  NotificationDeliveryMetrics.recordDelivery({
    channel: NotificationDeliveryChannel.Call,
    provider: NotificationDeliveryProvider.Plivo,
    providerConfig: getProviderConfigOfCallback(data.query),
    isOnCallPage: Boolean(callLog.userOnCallLogTimelineId),
    status: mapped.deliveryStatus,
    timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
      callLog.createdAt,
    ),
    projectId: callLog.projectId,
  });

  if (callLog.userOnCallLogTimelineId) {
    await recordProviderReport({
      userOnCallLogTimelineId: callLog.userOnCallLogTimelineId,
      status: mapped.notificationStatus,
      statusMessage,
    });
  }

  return { statusCode: 200, message: "OK" };
}
