import crypto from "crypto";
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
import CallStatus from "Common/Types/Call/CallStatus";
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
import {
  AzureAcsCallSessionState,
  loadAzureAcsCallState,
  terminateAzureAcsCall,
  triggerAzureAcsConnectedAction,
} from "./AzureAcsCallProvider";
import {
  getProviderConfigOfAccount,
  getProviderConfigOfCallback,
} from "../../Utils/StatusCallbackProviderConfig";
import {
  writeCallProviderReport,
  writeSmsProviderReport,
} from "../../Utils/ProviderReportWrite";

const AZURE_DTMF_TONE_TO_DIGIT: Readonly<Record<string, string>> = {
  zero: "0",
  one: "1",
  two: "2",
  three: "3",
  four: "4",
  five: "5",
  six: "6",
  seven: "7",
  eight: "8",
  nine: "9",
  star: "*",
  pound: "#",
};

export function mapAzureDtmfTonesToDigits(
  tones: ReadonlyArray<string>,
): string {
  return tones
    .map((tone: string): string => {
      const normalized: string = tone.trim().toLowerCase();
      return AZURE_DTMF_TONE_TO_DIGIT[normalized] || tone.trim();
    })
    .join("");
}

export function mapAzureSmsDeliveryStatus(
  raw: string | undefined,
): SmsStatus | null {
  switch ((raw || "").trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "expired":
    case "optedout":
    case "undeliverable":
      return SmsStatus.Undelivered;
    case "failed":
      return SmsStatus.Failed;
    case "pending":
    case "accepted":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

function timingSafeEqualStr(a: string, b: string): boolean {
  const bufA: Buffer = Buffer.from(a, "utf8");
  const bufB: Buffer = Buffer.from(b, "utf8");

  if (bufA.length !== bufB.length || bufA.length === 0) {
    return false;
  }

  return crypto.timingSafeEqual(bufA, bufB);
}

interface AzureEventGridAuthMatch {
  account: NotificationProviderConfig;
  projectId?: string | undefined;
}

/*
 * The account(s) whose Event Grid subscription an event came in on, by the
 * webhookSecret in its address: the installation's own Azure Communication
 * Services config, or project config(s). Empty when no config has the secret.
 */
async function findAzureEventGridTokenMatches(
  token: string,
): Promise<Array<AzureEventGridAuthMatch>> {
  const clean: string = (token || "").trim();

  if (!clean) {
    return [];
  }

  const candidates: Array<{
    secret: string;
    account: NotificationProviderConfig;
    projectId?: string | undefined;
  }> = [];
  const globalSms: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(TwilioMessageKind.SMS);

  if (
    globalSms?.providerType ===
      CallAndSmsProviderType.AzureCommunicationServices &&
    typeof globalSms.providerSecrets?.["webhookSecret"] === "string" &&
    globalSms.providerSecrets["webhookSecret"].trim()
  ) {
    candidates.push({
      secret: globalSms.providerSecrets["webhookSecret"].trim(),
      account: NotificationProviderConfig.Global,
    });
  }

  const projectConfigs: Array<ProjectCallSMSConfig> =
    await ProjectCallSMSConfigService.findBy({
      query: {
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
      },
      select: { projectId: true, providerSecrets: true },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

  for (const cfg of projectConfigs) {
    const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);
    if (
      typeof parsed["webhookSecret"] === "string" &&
      parsed["webhookSecret"].trim()
    ) {
      candidates.push({
        secret: parsed["webhookSecret"].trim(),
        account: NotificationProviderConfig.Project,
        projectId: cfg.projectId?.toString(),
      });
    }
  }

  const matches: Array<AzureEventGridAuthMatch> = [];

  for (const expected of candidates) {
    if (timingSafeEqualStr(clean, expected.secret)) {
      matches.push({
        account: expected.account,
        projectId: expected.projectId,
      });
    }
  }

  return matches;
}

function resolveAuthorizedAzureAccount(
  matches: Array<AzureEventGridAuthMatch>,
  targetProjectId?: string | undefined,
): NotificationProviderConfig | null {
  if (targetProjectId) {
    const projectMatch: AzureEventGridAuthMatch | undefined = matches.find(
      (match: AzureEventGridAuthMatch): boolean => {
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

  const globalMatch: AzureEventGridAuthMatch | undefined = matches.find(
    (match: AzureEventGridAuthMatch): boolean => {
      return match.account === NotificationProviderConfig.Global;
    },
  );

  return globalMatch ? globalMatch.account : null;
}

async function findAzureAcsAccessKey(data: {
  endpoint: string;
  projectId?: ObjectID | undefined;
}): Promise<string | null> {
  const targetEndpoint: string = data.endpoint
    .replace(/\/+$/, "")
    .toLowerCase();

  const globalCall: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(TwilioMessageKind.Call);

  if (
    globalCall?.providerType ===
      CallAndSmsProviderType.AzureCommunicationServices &&
    typeof globalCall.providerConfig?.["endpoint"] === "string" &&
    globalCall.providerConfig["endpoint"].replace(/\/+$/, "").toLowerCase() ===
      targetEndpoint &&
    typeof globalCall.providerSecrets?.["accessKey"] === "string"
  ) {
    return globalCall.providerSecrets["accessKey"];
  }

  if (data.projectId) {
    const projectConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: {
          projectId: data.projectId,
          providerType: CallAndSmsProviderType.AzureCommunicationServices,
        },
        select: { providerConfig: true, providerSecrets: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    for (const cfg of projectConfigs) {
      const ep: unknown = cfg.providerConfig?.["endpoint"];
      const parsed: JSONObject = parseProviderSecretsJSON(cfg.providerSecrets);

      if (
        typeof ep === "string" &&
        ep.replace(/\/+$/, "").toLowerCase() === targetEndpoint &&
        typeof parsed["accessKey"] === "string"
      ) {
        return parsed["accessKey"];
      }
    }
  }

  return null;
}

export async function processAzureEventGridSmsWebhook(data: {
  token: string;
  events: Array<JSONObject>;
}): Promise<{
  statusCode: number;
  jsonBody?: JSONObject | undefined;
  text?: string | undefined;
}> {
  // The account whose Event Grid subscription the events came in on.
  const authMatches: Array<AzureEventGridAuthMatch> =
    await findAzureEventGridTokenMatches(data.token);

  if (authMatches.length === 0) {
    return { statusCode: 403, text: "Forbidden" };
  }

  for (const event of data.events) {
    const eventType: string = String(event["eventType"] || event["type"] || "");
    const eventData: JSONObject = (event["data"] || {}) as JSONObject;

    // 1. Azure Event Grid Subscription Validation Handshake
    if (eventType === "Microsoft.EventGrid.SubscriptionValidationEvent") {
      const validationCode: string = String(eventData["validationCode"] || "");
      return {
        statusCode: 200,
        jsonBody: { validationResponse: validationCode },
      };
    }

    // 2. SMS Delivery Report
    if (eventType === "Microsoft.Communication.SMSDeliveryReportReceived") {
      const deliveryStatusRaw: string = String(
        eventData["deliveryStatus"] || "",
      );
      const nextStatus: SmsStatus | null =
        mapAzureSmsDeliveryStatus(deliveryStatusRaw);

      if (!nextStatus) {
        continue;
      }

      const tag: string =
        typeof eventData["tag"] === "string" ? eventData["tag"].trim() : "";
      const messageId: string =
        typeof eventData["messageId"] === "string"
          ? eventData["messageId"].trim()
          : "";

      let smsLog: SmsLog | null = null;

      if (tag) {
        try {
          smsLog = await SmsLogService.findOneById({
            id: new ObjectID(tag),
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
          query: { providerMessageId: messageId },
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
        continue;
      }

      if (
        smsLog.providerType &&
        smsLog.providerType !==
          CallAndSmsProviderType.AzureCommunicationServices
      ) {
        continue;
      }

      const account: NotificationProviderConfig | null =
        resolveAuthorizedAzureAccount(
          authMatches,
          smsLog.projectId?.toString(),
        );

      if (!account) {
        continue;
      }

      const details: string =
        typeof eventData["deliveryStatusDetails"] === "string"
          ? eventData["deliveryStatusDetails"].trim()
          : "";
      const statusMessage: string = details
        ? `Azure ACS reported SMS status: ${deliveryStatusRaw} (${details}).`
        : `Azure ACS reported SMS status: ${deliveryStatusRaw}.`;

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
          provider: NotificationDeliveryProvider.AzureCommunicationServices,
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
    }
  }

  return { statusCode: 200, text: "OK" };
}

// How a call ended, as one of its Call Automation events says it.
export interface AzureAcsCallOutcome {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  /*
   * What the on-call notification the call was made for becomes, while it
   * is only sent. Null leaves it as the call's send wrote it: a call that
   * connected is a sent notification until the person presses 1.
   */
  notificationStatus: UserNotificationStatus | null;
  statusMessage: string;
}

/*
 * How a call ended, from one of its Call Automation events: it connected -
 * the person, or their voicemail, picked up (CallConnected) - or it could
 * not be placed: the line was busy, nobody answered, or it failed
 * (CreateCallFailed). Null for every other event: what plays on a call
 * that connected, what the person presses, and its hanging up.
 */
export function mapAzureAcsCallEvent(event: {
  type: string;
  data: JSONObject;
}): AzureAcsCallOutcome | null {
  if (event.type === "Microsoft.Communication.CallConnected") {
    return {
      callStatus: CallStatus.Success,
      deliveryStatus: NotificationDeliveryStatus.Answered,
      notificationStatus: null,
      statusMessage: "Azure ACS call connected.",
    };
  }

  if (event.type !== "Microsoft.Communication.CreateCallFailed") {
    return null;
  }

  const resultInfo: JSONObject = (event.data["resultInformation"] ||
    {}) as JSONObject;
  const code: number = Number(resultInfo["code"] || 0);
  const subCode: number = Number(resultInfo["subCode"] || 0);
  const callStatus: CallStatus =
    code === 486 || subCode === 486
      ? CallStatus.Busy
      : code === 480 || code === 408
        ? CallStatus.MissedCall
        : CallStatus.Error;

  return {
    callStatus: callStatus,
    deliveryStatus:
      callStatus === CallStatus.Error
        ? NotificationDeliveryStatus.Failed
        : NotificationDeliveryStatus.NotAnswered,
    notificationStatus:
      callStatus === CallStatus.Error
        ? UserNotificationStatus.Error
        : UserNotificationStatus.NotAnswered,
    statusMessage: `Azure ACS call failed (${String(resultInfo["message"] || code || "unknown")}).`,
  };
}

export async function processAzureAcsCallEventsWebhook(data: {
  callLogIdRaw: string;
  token: string;
  events: Array<JSONObject>;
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

  const state: AzureAcsCallSessionState | null = await loadAzureAcsCallState(
    callLogId.toString(),
  );
  const accessKey: string | null = state
    ? await findAzureAcsAccessKey({
        endpoint: state.endpoint,
        projectId: callLog.projectId,
      })
    : null;

  for (const event of data.events) {
    const eventType: string = String(event["type"] || event["eventType"] || "");
    const eventData: JSONObject = (event["data"] || {}) as JSONObject;
    const callConnectionId: string = String(
      eventData["callConnectionId"] || "",
    );

    if (
      eventType === "Microsoft.Communication.CallConnected" &&
      state &&
      accessKey &&
      callConnectionId
    ) {
      await triggerAzureAcsConnectedAction({
        state,
        callConnectionId,
        accessKey,
      });
    }

    if (eventType === "Microsoft.Communication.RecognizeCompleted") {
      const dtmfResult: JSONObject | undefined =
        eventData["dtmfResult"] && typeof eventData["dtmfResult"] === "object"
          ? (eventData["dtmfResult"] as JSONObject)
          : undefined;
      const tones: Array<string> = Array.isArray(dtmfResult?.["tones"])
        ? (dtmfResult!["tones"] as Array<string>)
        : [];
      const digits: string = mapAzureDtmfTonesToDigits(tones);

      if (digits && state?.gatherResponseUrl) {
        // Deliver captured DTMF digits to OneUptime's existing keypad handler URL.
        await ProviderHttpClient.request({
          providerName: "Azure ACS DTMF Bridge",
          mode: "private",
          url: state.gatherResponseUrl,
          method: "POST",
          headers: {
            "Content-Type": "application/x-www-form-urlencoded",
          },
          body: new globalThis.URLSearchParams({ Digits: digits }).toString(),
          maxAttempts: 1,
        });
      }

      if (state && accessKey && callConnectionId) {
        await terminateAzureAcsCall({
          endpoint: state.endpoint,
          callConnectionId,
          accessKey,
        });
      }
      continue;
    }

    if (eventType === "Microsoft.Communication.PlayCompleted") {
      if (state && accessKey && callConnectionId) {
        await terminateAzureAcsCall({
          endpoint: state.endpoint,
          callConnectionId,
          accessKey,
        });
      }
      continue;
    }

    const outcome: AzureAcsCallOutcome | null = mapAzureAcsCallEvent({
      type: eventType,
      data: eventData,
    });

    if (!outcome) {
      continue;
    }

    /*
     * How the call ended, if this event wrote it: counted once - a call
     * that connected as answered, one that could not be placed as not
     * answered or failed - as every call provider's is (#13497).
     */
    const deliveryStatus: NotificationDeliveryStatus | null =
      await writeCallProviderReport({
        callLog: callLog,
        callStatus: outcome.callStatus,
        statusMessage: outcome.statusMessage,
        deliveryStatus: outcome.deliveryStatus,
      });

    if (deliveryStatus) {
      NotificationDeliveryMetrics.recordDelivery({
        channel: NotificationDeliveryChannel.Call,
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        providerConfig: getProviderConfigOfCallback(data.query),
        isOnCallPage: Boolean(callLog.userOnCallLogTimelineId),
        status: deliveryStatus,
        // From the call's placing to its connecting, or to Azure giving up.
        timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
          callLog.createdAt,
        ),
        projectId: callLog.projectId,
      });
    }

    if (outcome.notificationStatus && callLog.userOnCallLogTimelineId) {
      await recordProviderReport({
        userOnCallLogTimelineId: callLog.userOnCallLogTimelineId,
        status: outcome.notificationStatus,
        statusMessage: outcome.statusMessage,
      });
    }
  }

  return { statusCode: 200, message: "OK" };
}
