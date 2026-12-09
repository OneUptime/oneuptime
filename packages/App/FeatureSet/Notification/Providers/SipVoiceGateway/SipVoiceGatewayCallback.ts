import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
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
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import { getGlobalChannelProviderConfig } from "../../Config";
import { isStatusCallbackTokenValid } from "../../Utils/StatusCallbackToken";
import { verifySipVoiceGatewaySignature } from "./SipVoiceGatewayCallProvider";
import { getProviderConfigOfCallback } from "../../Utils/StatusCallbackProviderConfig";
import { writeCallProviderReport } from "../../Utils/ProviderReportWrite";

export interface MappedSipVoiceOutcome {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
}

export function mapSipVoiceGatewayOutcome(
  rawStatus: string | undefined,
): MappedSipVoiceOutcome | null {
  switch ((rawStatus || "").trim().toLowerCase()) {
    case "answered":
    case "completed":
    case "success":
      return {
        callStatus: CallStatus.Success,
        deliveryStatus: NotificationDeliveryStatus.Answered,
        notificationStatus: UserNotificationStatus.Sent,
      };
    case "busy":
      return {
        callStatus: CallStatus.Busy,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "no-answer":
    case "no_answer":
    case "timeout":
    case "missed":
      return {
        callStatus: CallStatus.MissedCall,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "failed":
    case "error":
    case "rejected":
      return {
        callStatus: CallStatus.Error,
        deliveryStatus: NotificationDeliveryStatus.Failed,
        notificationStatus: UserNotificationStatus.Error,
      };
    default:
      return null;
  }
}

function readSecretFromObject(obj: JSONObject | undefined): string {
  if (!obj) {
    return "";
  }

  const primary: unknown = obj["gatewaySecret"];
  if (typeof primary === "string" && primary.trim()) {
    return primary.trim();
  }

  const secondary: unknown = obj["sharedSecret"];
  if (typeof secondary === "string" && secondary.trim()) {
    return secondary.trim();
  }

  return "";
}

async function getCandidateSipGatewaySecrets(
  projectId?: ObjectID | undefined,
): Promise<Array<string>> {
  const secrets: Array<string> = [];

  const globalCall: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(TwilioMessageKind.Call);

  if (globalCall?.providerType === CallAndSmsProviderType.SipVoiceGateway) {
    const globalSecret: string = readSecretFromObject(
      globalCall.providerSecrets,
    );
    if (globalSecret) {
      secrets.push(globalSecret);
    }
  }

  const projectConfigs: Array<ProjectCallSMSConfig> =
    await ProjectCallSMSConfigService.findBy({
      query: {
        providerType: CallAndSmsProviderType.SipVoiceGateway,
        ...(projectId ? { projectId } : {}),
      },
      select: { providerSecrets: true },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

  for (const cfg of projectConfigs) {
    const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
    const sec: string = readSecretFromObject(parsed);
    if (sec && !secrets.includes(sec)) {
      secrets.push(sec);
    }
  }

  return secrets;
}

export async function processSipVoiceGatewayStatusCallback(data: {
  callLogIdRaw: string;
  token: string;
  rawBody: string;
  signatureHeader?: string | undefined;
  body: JSONObject;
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

  const candidateSecrets: Array<string> = await getCandidateSipGatewaySecrets(
    callLog.projectId,
  );

  if (candidateSecrets.length > 0) {
    const verified: boolean = candidateSecrets.some((sec: string): boolean => {
      return verifySipVoiceGatewaySignature(
        data.rawBody,
        data.signatureHeader,
        sec,
      );
    });

    if (!verified) {
      return { statusCode: 403, message: "Forbidden" };
    }
  }

  const rawStatus: string = String(
    data.body["status"] || data.body["outcome"] || "",
  );
  const mapped: MappedSipVoiceOutcome | null =
    mapSipVoiceGatewayOutcome(rawStatus);

  if (!mapped) {
    return { statusCode: 200, message: "OK" };
  }

  if (!callLog.status || !isCallStatusBeforeAnOutcome(callLog.status)) {
    return { statusCode: 200, message: "OK" };
  }

  const sipCode: string =
    data.body["sipStatusCode"] !== undefined &&
    data.body["sipStatusCode"] !== null
      ? `SIP ${String(data.body["sipStatusCode"])}`
      : "";
  const dtmfDigit: string =
    typeof data.body["dtmfDigit"] === "string" && data.body["dtmfDigit"].trim()
      ? `DTMF ${data.body["dtmfDigit"].trim()}`
      : "";
  const detailParts: Array<string> = [sipCode, dtmfDigit].filter(Boolean);
  const baseMessage: string =
    typeof data.body["statusMessage"] === "string" &&
    data.body["statusMessage"].trim()
      ? data.body["statusMessage"].trim()
      : `SIP Voice Gateway reported call status: ${rawStatus}.`;
  const statusMessage: string =
    detailParts.length > 0
      ? `${baseMessage} (${detailParts.join(", ")})`
      : baseMessage;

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
      provider: NotificationDeliveryProvider.SipVoiceGateway,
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
