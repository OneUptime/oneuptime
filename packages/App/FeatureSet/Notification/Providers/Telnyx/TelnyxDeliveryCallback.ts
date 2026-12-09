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
import { verifyTelnyxWebhookSignature } from "./TelnyxWebhookSignature";
import { getProviderConfigOfCallback } from "../../Utils/StatusCallbackProviderConfig";

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

export function mapTelnyxSmsStatus(raw: string | undefined): SmsStatus | null {
  switch ((raw || "").trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "delivery_failed":
    case "delivery_unconfirmed":
    case "undelivered":
      return SmsStatus.Undelivered;
    case "sending_failed":
    case "failed":
      return SmsStatus.Failed;
    case "queued":
    case "sending":
    case "sent":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

export function mapTelnyxCallStatus(data: {
  callStatus?: string | undefined;
  answeredBy?: string | undefined;
}): {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
} | null {
  const amd: string = (data.answeredBy || "").trim().toLowerCase();

  if (
    amd === "machine_start" ||
    amd === "machine_end_beep" ||
    amd === "machine_end_silence" ||
    amd === "machine_end_other" ||
    amd === "fax"
  ) {
    return {
      callStatus: CallStatus.Voicemail,
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
      notificationStatus: UserNotificationStatus.NotAnswered,
    };
  }

  switch ((data.callStatus || "").trim().toLowerCase()) {
    case "completed":
    case "answered":
      return {
        callStatus: CallStatus.Success,
        deliveryStatus: NotificationDeliveryStatus.Answered,
        notificationStatus: UserNotificationStatus.Sent,
      };
    case "no-answer":
    case "no_answer":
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

async function getCandidateTelnyxPublicKeys(data: {
  projectId?: ObjectID | undefined;
  kind: TwilioMessageKind;
}): Promise<Array<string>> {
  const keys: Array<string> = [];

  const globalCfg: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(data.kind);

  if (globalCfg?.providerType === CallAndSmsProviderType.Telnyx) {
    const pk: unknown =
      globalCfg.providerSecrets?.["publicKey"] ||
      globalCfg.providerConfig?.["publicKey"];
    if (typeof pk === "string" && pk.trim()) {
      keys.push(pk.trim());
    }
  }

  if (data.projectId) {
    const projectConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: {
          projectId: data.projectId,
          providerType: CallAndSmsProviderType.Telnyx,
        },
        select: {
          providerConfig: true,
          providerSecrets: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    for (const cfg of projectConfigs) {
      const secrets: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
      const pk: unknown =
        secrets["publicKey"] || cfg.providerConfig?.["publicKey"];
      if (typeof pk === "string" && pk.trim()) {
        keys.push(pk.trim());
      }
    }
  }

  return keys;
}

function verifyAgainstAnyKey(data: {
  rawBody: string;
  signatureBase64: string | undefined;
  timestampHeader: string | undefined;
  candidatePublicKeys: ReadonlyArray<string>;
}): boolean {
  if (data.candidatePublicKeys.length === 0) {
    // No public key configured; rely on the constant-time per-log URL token.
    return true;
  }

  for (const pk of data.candidatePublicKeys) {
    if (
      verifyTelnyxWebhookSignature({
        rawBody: data.rawBody,
        signatureBase64: data.signatureBase64,
        timestampHeader: data.timestampHeader,
        publicKey: pk,
      })
    ) {
      return true;
    }
  }

  return false;
}

export async function processTelnyxSmsStatusCallback(data: {
  smsLogIdRaw: string;
  token: string;
  rawBody: string;
  body: JSONObject;
  signatureBase64?: string | undefined;
  timestampHeader?: string | undefined;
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

  const candidateKeys: Array<string> = await getCandidateTelnyxPublicKeys({
    projectId: smsLog.projectId,
    kind: TwilioMessageKind.SMS,
  });

  if (
    !verifyAgainstAnyKey({
      rawBody: data.rawBody,
      signatureBase64: data.signatureBase64,
      timestampHeader: data.timestampHeader,
      candidatePublicKeys: candidateKeys,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  // Telnyx v2 messaging webhook shape: { data: { event_type, payload: { to: [{ status }] } } }
  const dataObj: JSONObject = (data.body["data"] || data.body) as JSONObject;
  const payloadObj: JSONObject = (dataObj["payload"] || dataObj) as JSONObject;
  const toArr: Array<JSONObject> = Array.isArray(payloadObj["to"])
    ? (payloadObj["to"] as Array<JSONObject>)
    : [];
  const rawStatus: string =
    (toArr[0] && typeof toArr[0]["status"] === "string"
      ? toArr[0]["status"]
      : undefined) ||
    (typeof payloadObj["status"] === "string" ? payloadObj["status"] : "") ||
    (dataObj["event_type"] === "message.finalized" ? "delivered" : "");

  const nextStatus: SmsStatus | null = mapTelnyxSmsStatus(rawStatus);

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

  const statusMessage: string = `Telnyx reported SMS status: ${rawStatus}.`;

  await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
    id: smsLogId,
    data: {
      status: nextStatus,
      statusMessage,
    },
    expectedData: {
      status: smsLog.status!,
    },
  });

  if (FINAL_SMS_STATUSES.includes(nextStatus)) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.SMS,
      provider: NotificationDeliveryProvider.Telnyx,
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

export async function processTelnyxCallStatusCallback(data: {
  callLogIdRaw: string;
  token: string;
  rawBody: string;
  body: JSONObject;
  signatureBase64?: string | undefined;
  timestampHeader?: string | undefined;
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

  const candidateKeys: Array<string> = await getCandidateTelnyxPublicKeys({
    projectId: callLog.projectId,
    kind: TwilioMessageKind.Call,
  });

  if (
    !verifyAgainstAnyKey({
      rawBody: data.rawBody,
      signatureBase64: data.signatureBase64,
      timestampHeader: data.timestampHeader,
      candidatePublicKeys: candidateKeys,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const rawCallStatus: string | undefined =
    typeof data.body["CallStatus"] === "string"
      ? data.body["CallStatus"]
      : undefined;
  const rawAnsweredBy: string | undefined =
    typeof data.body["AnsweredBy"] === "string"
      ? data.body["AnsweredBy"]
      : undefined;

  const mapped: {
    callStatus: CallStatus;
    deliveryStatus: NotificationDeliveryStatus;
    notificationStatus: UserNotificationStatus;
  } | null = mapTelnyxCallStatus({
    callStatus: rawCallStatus,
    answeredBy: rawAnsweredBy,
  });

  if (!mapped) {
    return { statusCode: 200, message: "OK" };
  }

  if (callLog.status && !isCallStatusBeforeAnOutcome(callLog.status)) {
    return { statusCode: 200, message: "OK" };
  }

  const statusMessage: string = rawAnsweredBy
    ? `Telnyx reported call status: ${mapped.callStatus} (AnsweredBy: ${rawAnsweredBy}).`
    : `Telnyx reported call status: ${mapped.callStatus}.`;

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
    provider: NotificationDeliveryProvider.Telnyx,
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
