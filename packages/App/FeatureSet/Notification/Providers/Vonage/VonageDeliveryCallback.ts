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
import { verifyVonageWebhookJwt } from "./VonageAuth";
import { getProviderConfigOfCallback } from "../../Utils/StatusCallbackProviderConfig";
import {
  writeCallProviderReport,
  writeSmsProviderReport,
} from "../../Utils/ProviderReportWrite";

export function mapVonageSmsStatus(raw: string | undefined): SmsStatus | null {
  switch ((raw || "").trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "expired":
    case "rejected":
    case "undeliverable":
      return SmsStatus.Undelivered;
    case "failed":
    case "unknown":
      return SmsStatus.Failed;
    case "accepted":
    case "buffered":
    case "submitted":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

export function mapVonageCallStatus(raw: string | undefined): {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
} | null {
  switch ((raw || "").trim().toLowerCase()) {
    /*
     * Picked up, and ended. Not "answered": Vonage says that as the call is
     * picked up - by the person, or by their voicemail - while it goes on,
     * and says how it ended later: completed, or machine first. Read as an
     * end, every answered call ended twice, and a call voicemail picked up
     * ended answered and then not answered (#13497).
     */
    case "completed":
      return {
        callStatus: CallStatus.Success,
        deliveryStatus: NotificationDeliveryStatus.Answered,
        notificationStatus: UserNotificationStatus.Sent,
      };
    case "machine":
      return {
        callStatus: CallStatus.Voicemail,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "timeout":
    case "unanswered":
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
    case "rejected":
    case "cancelled":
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

async function getCandidateVonageSecrets(data: {
  projectId?: ObjectID | undefined;
  kind: TwilioMessageKind;
}): Promise<Array<string>> {
  const secrets: Array<string> = [];

  const globalCfg: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(data.kind);

  if (
    globalCfg?.providerType === CallAndSmsProviderType.Vonage &&
    typeof globalCfg.providerSecrets?.["signatureSecret"] === "string" &&
    globalCfg.providerSecrets["signatureSecret"].trim()
  ) {
    secrets.push(globalCfg.providerSecrets["signatureSecret"].trim());
  }

  if (data.projectId) {
    const projectConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: {
          projectId: data.projectId,
          providerType: CallAndSmsProviderType.Vonage,
        },
        select: { providerSecrets: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    for (const cfg of projectConfigs) {
      const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
      if (
        typeof parsed["signatureSecret"] === "string" &&
        parsed["signatureSecret"].trim()
      ) {
        secrets.push(parsed["signatureSecret"].trim());
      }
    }
  }

  return secrets;
}

function verifyAgainstAnySecret(data: {
  authorizationHeader: string | undefined;
  rawBody?: string | undefined;
  candidateSecrets: ReadonlyArray<string>;
}): boolean {
  if (data.candidateSecrets.length === 0) {
    return true;
  }

  for (const secret of data.candidateSecrets) {
    if (
      verifyVonageWebhookJwt({
        authorizationHeader: data.authorizationHeader,
        signatureSecret: secret,
        rawBody: data.rawBody,
      })
    ) {
      return true;
    }
  }

  return false;
}

export async function processVonageSmsStatusCallback(data: {
  smsLogIdRaw: string;
  token: string;
  rawBody?: string | undefined;
  body: JSONObject;
  authorizationHeader?: string | undefined;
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

  const secrets: Array<string> = await getCandidateVonageSecrets({
    projectId: smsLog.projectId,
    kind: TwilioMessageKind.SMS,
  });

  if (
    !verifyAgainstAnySecret({
      authorizationHeader: data.authorizationHeader,
      rawBody: data.rawBody,
      candidateSecrets: secrets,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const rawStatus: string = String(data.body["status"] || "");
  const nextStatus: SmsStatus | null = mapVonageSmsStatus(rawStatus);

  if (!nextStatus) {
    return { statusCode: 200, message: "OK" };
  }

  const errCode: string | undefined =
    typeof data.body["err-code"] === "string" && data.body["err-code"] !== "0"
      ? data.body["err-code"]
      : undefined;
  const statusMessage: string = `Vonage reported SMS status: ${rawStatus}${errCode ? ` (code ${errCode})` : ""}.`;

  // The final status this report moved the log into, counted once.
  const deliveryStatus: NotificationDeliveryStatus | null =
    await writeSmsProviderReport({
      smsLog: smsLog,
      status: nextStatus,
      statusMessage: statusMessage,
      errorCode: errCode,
    });

  if (deliveryStatus) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.SMS,
      provider: NotificationDeliveryProvider.Vonage,
      providerConfig: getProviderConfigOfCallback(data.query),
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

export async function processVonageCallStatusCallback(data: {
  callLogIdRaw: string;
  token: string;
  rawBody?: string | undefined;
  body: JSONObject;
  authorizationHeader?: string | undefined;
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
      statusMessage: true,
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

  const secrets: Array<string> = await getCandidateVonageSecrets({
    projectId: callLog.projectId,
    kind: TwilioMessageKind.Call,
  });

  if (
    !verifyAgainstAnySecret({
      authorizationHeader: data.authorizationHeader,
      rawBody: data.rawBody,
      candidateSecrets: secrets,
    })
  ) {
    return { statusCode: 403, message: "Forbidden" };
  }

  const rawStatus: string = String(data.body["status"] || "");
  const mapped: {
    callStatus: CallStatus;
    deliveryStatus: NotificationDeliveryStatus;
    notificationStatus: UserNotificationStatus;
  } | null = mapVonageCallStatus(rawStatus);

  if (!mapped) {
    return { statusCode: 200, message: "OK" };
  }

  if (callLog.status && !isCallStatusBeforeAnOutcome(callLog.status)) {
    return { statusCode: 200, message: "OK" };
  }

  const statusMessage: string = `Vonage reported call status: ${rawStatus}.`;

  // How the call ended, if this report wrote it: counted once.
  const deliveryStatus: NotificationDeliveryStatus | null =
    await writeCallProviderReport({
      callLog: callLog,
      callStatus: mapped.callStatus,
      statusMessage: statusMessage,
      deliveryStatus: mapped.deliveryStatus,
    });

  if (deliveryStatus) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.Call,
      provider: NotificationDeliveryProvider.Vonage,
      providerConfig: getProviderConfigOfCallback(data.query),
      isOnCallPage: Boolean(callLog.userOnCallLogTimelineId),
      status: deliveryStatus,
      timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
        callLog.createdAt,
      ),
      projectId: callLog.projectId,
    });
  }

  if (callLog.userOnCallLogTimelineId) {
    await recordProviderReport({
      userOnCallLogTimelineId: callLog.userOnCallLogTimelineId,
      status: mapped.notificationStatus,
      statusMessage,
    });
  }

  return { statusCode: 200, message: "OK" };
}
