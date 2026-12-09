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
  NotificationProviderConfig,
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
import ProviderHttpClient from "../../Utils/ProviderHttpClient";
import { isStatusCallbackTokenValid } from "../../Utils/StatusCallbackToken";
import { verifySinchVoiceCallbackSignature } from "./SinchAuth";
import {
  buildSinchSvamlRunMenu,
  loadSinchVoiceCallState,
  SinchVoiceCallState,
} from "./SinchCallProvider";
import {
  getProviderConfigOfAccount,
  getProviderConfigOfCallback,
} from "../../Utils/StatusCallbackProviderConfig";

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

export function mapSinchSmsStatus(raw: string | undefined): SmsStatus | null {
  switch ((raw || "").trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "expired":
    case "rejected":
    case "aborted":
    case "cancelled":
    case "deleted":
      return SmsStatus.Undelivered;
    case "failed":
    case "unknown":
      return SmsStatus.Failed;
    case "queued":
    case "dispatched":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

export function mapSinchDiceOutcome(data: {
  result?: string | undefined;
  reason?: string | undefined;
}): {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
} | null {
  const result: string = (data.result || "").trim().toUpperCase();
  const reason: string = (data.reason || "").trim().toUpperCase();

  if (
    result === "ANSWERED" ||
    reason === "CALLEEHANGUP" ||
    reason === "CALLERHANGUP"
  ) {
    return {
      callStatus: CallStatus.Success,
      deliveryStatus: NotificationDeliveryStatus.Answered,
      notificationStatus: UserNotificationStatus.Sent,
    };
  }

  if (result === "BUSY") {
    return {
      callStatus: CallStatus.Busy,
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
      notificationStatus: UserNotificationStatus.NotAnswered,
    };
  }

  if (result === "NOANSWER" || reason === "TIMEOUT") {
    return {
      callStatus: CallStatus.MissedCall,
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
      notificationStatus: UserNotificationStatus.NotAnswered,
    };
  }

  if (result === "FAILED" || result === "DENIED" || result === "N/A") {
    return {
      callStatus: CallStatus.Error,
      deliveryStatus: NotificationDeliveryStatus.Failed,
      notificationStatus: UserNotificationStatus.Error,
    };
  }

  return null;
}

// A Sinch voice application that may sign a callback, and whose account it is.
interface SinchVoiceApp {
  applicationKey: string;
  applicationSecret: string;
  account: NotificationProviderConfig;
}

async function getCandidateSinchVoiceApps(): Promise<Array<SinchVoiceApp>> {
  const apps: Array<SinchVoiceApp> = [];

  const globalCall: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(TwilioMessageKind.Call);

  if (
    globalCall?.providerType === CallAndSmsProviderType.Sinch &&
    typeof globalCall.providerConfig?.["applicationKey"] === "string" &&
    typeof globalCall.providerSecrets?.["applicationSecret"] === "string"
  ) {
    apps.push({
      applicationKey: globalCall.providerConfig["applicationKey"].trim(),
      applicationSecret: globalCall.providerSecrets["applicationSecret"].trim(),
      account: NotificationProviderConfig.Global,
    });
  }

  const projectConfigs: Array<ProjectCallSMSConfig> =
    await ProjectCallSMSConfigService.findBy({
      query: { providerType: CallAndSmsProviderType.Sinch },
      select: { providerConfig: true, providerSecrets: true },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

  for (const cfg of projectConfigs) {
    const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
    const key: unknown = cfg.providerConfig?.["applicationKey"];
    const secret: unknown = parsed["applicationSecret"];

    if (
      typeof key === "string" &&
      key.trim() &&
      typeof secret === "string" &&
      secret.trim()
    ) {
      apps.push({
        applicationKey: key.trim(),
        applicationSecret: secret.trim(),
        account: NotificationProviderConfig.Project,
      });
    }
  }

  return apps;
}

export async function processSinchSmsStatusCallback(data: {
  smsLogIdRaw: string;
  token: string;
  body: JSONObject;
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

  const rawStatus: string = String(data.body["status"] || "");
  const nextStatus: SmsStatus | null = mapSinchSmsStatus(rawStatus);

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

  const code: string | undefined =
    data.body["code"] !== undefined && data.body["code"] !== null
      ? String(data.body["code"])
      : undefined;
  const statusMessage: string = `Sinch reported SMS status: ${rawStatus}${code ? ` (code ${code})` : ""}.`;

  await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
    id: smsLogId,
    data: {
      status: nextStatus,
      statusMessage,
      ...(code && nextStatus !== SmsStatus.Delivered
        ? { errorCode: code }
        : {}),
    },
    expectedData: {
      status: smsLog.status!,
    },
  });

  if (FINAL_SMS_STATUSES.includes(nextStatus)) {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.SMS,
      provider: NotificationDeliveryProvider.Sinch,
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

export async function processSinchVoiceCallback(data: {
  path: string;
  rawBody: string;
  contentType: string;
  timestampHeader?: string | undefined;
  authorizationHeader?: string | undefined;
  body: JSONObject;
}): Promise<{ statusCode: number; svaml: JSONObject }> {
  const apps: Array<SinchVoiceApp> = await getCandidateSinchVoiceApps();

  // The application that signed the callback: the call went out on its account.
  const signedBy: SinchVoiceApp | undefined = apps.find(
    (app: SinchVoiceApp): boolean => {
      return verifySinchVoiceCallbackSignature({
        method: "POST",
        path: data.path,
        rawBody: data.rawBody,
        contentType: data.contentType,
        timestampHeader: data.timestampHeader,
        authorizationHeader: data.authorizationHeader,
        applicationKey: app.applicationKey,
        applicationSecret: app.applicationSecret,
      });
    },
  );

  if (!signedBy) {
    return { statusCode: 403, svaml: { error: "Forbidden" } };
  }

  const event: string = String(data.body["event"] || "").toLowerCase();
  let callLogIdStr: string = "";

  if (typeof data.body["custom"] === "string" && data.body["custom"].trim()) {
    try {
      const parsedCustom: Record<string, unknown> = JSON.parse(
        data.body["custom"],
      ) as Record<string, unknown>;
      if (typeof parsedCustom["callLogId"] === "string") {
        callLogIdStr = parsedCustom["callLogId"].trim();
      }
    } catch {
      callLogIdStr = data.body["custom"].trim();
    }
  }

  // ACE: Answered Call Event -> return SVAML runMenu or say+hangup
  if (event === "ace") {
    const state: SinchVoiceCallState | null = callLogIdStr
      ? await loadSinchVoiceCallState(callLogIdStr)
      : null;

    if (state) {
      return {
        statusCode: 200,
        svaml: buildSinchSvamlRunMenu(state),
      };
    }

    return {
      statusCode: 200,
      svaml: { action: { name: "continue" } },
    };
  }

  // PIE: Prompt Input Event -> bridge DTMF value to keypad URL & hang up
  if (event === "pie") {
    const menuResult: JSONObject = (data.body["menuResult"] ||
      {}) as JSONObject;
    const digitValue: string =
      typeof menuResult["value"] === "string" ? menuResult["value"].trim() : "";

    if (digitValue && callLogIdStr) {
      const state: SinchVoiceCallState | null =
        await loadSinchVoiceCallState(callLogIdStr);

      if (state?.gatherResponseUrl) {
        await ProviderHttpClient.request({
          providerName: "Sinch DTMF Bridge",
          mode: "private",
          url: state.gatherResponseUrl,
          method: "POST",
          headers: { "Content-Type": "application/x-www-form-urlencoded" },
          body: new globalThis.URLSearchParams({
            Digits: digitValue,
          }).toString(),
          maxAttempts: 1,
        });
      }
    }

    return {
      statusCode: 200,
      svaml: { action: { name: "hangup" } },
    };
  }

  // DiCE: Disconnected Call Event -> update CallLog, metrics, and on-call timeline
  if (event === "dice" && callLogIdStr) {
    let callLogId: ObjectID;

    try {
      callLogId = new ObjectID(callLogIdStr);
    } catch {
      return { statusCode: 200, svaml: {} };
    }

    const callLog: CallLog | null = await CallLogService.findOneById({
      id: callLogId,
      select: {
        _id: true,
        projectId: true,
        status: true,
        userOnCallLogTimelineId: true,
        createdAt: true,
      },
      props: { isRoot: true },
    });

    if (
      callLog &&
      callLog.status &&
      isCallStatusBeforeAnOutcome(callLog.status)
    ) {
      const mapped: {
        callStatus: CallStatus;
        deliveryStatus: NotificationDeliveryStatus;
        notificationStatus: UserNotificationStatus;
      } | null = mapSinchDiceOutcome({
        result:
          typeof data.body["result"] === "string"
            ? data.body["result"]
            : undefined,
        reason:
          typeof data.body["reason"] === "string"
            ? data.body["reason"]
            : undefined,
      });

      if (mapped) {
        const statusMessage: string = `Sinch DiCE reported call outcome: ${String(data.body["result"] || mapped.callStatus)} (${String(data.body["reason"] || "completed")}).`;

        await CallLogService.compareAndSetColumnsByIdWithoutHooks({
          id: callLogId,
          data: {
            status: mapped.callStatus,
            statusMessage,
          },
          expectedData: { status: callLog.status },
        });

        NotificationDeliveryMetrics.recordDelivery({
          channel: NotificationDeliveryChannel.Call,
          provider: NotificationDeliveryProvider.Sinch,
          providerConfig: getProviderConfigOfAccount(signedBy.account),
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
      }
    }
  }

  return { statusCode: 200, svaml: {} };
}
