import crypto from "crypto";
import CallAndSmsGatewayService, {
  CallAndSmsGatewayResult,
} from "../Services/CallAndSmsGatewayService";
import { isStatusCallbackTokenValid } from "../Utils/StatusCallbackToken";
import { getProviderConfigOfCallback } from "../Utils/StatusCallbackProviderConfig";
import {
  getCallAndSmsGateway,
  getGlobalChannelProviderConfig,
} from "../Config";
import { CallAndSmsGateway } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { parseProviderSecretsJSON } from "Common/Types/CallAndSMS/ProviderSecretMerge";
import CallStatus, {
  isCallStatusBeforeAnOutcome,
} from "Common/Types/Call/CallStatus";
import SmsStatus from "Common/Types/SmsStatus";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import SmsLogService from "Common/Server/Services/SmsLogService";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import { recordProviderReport } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import LIMIT_MAX from "Common/Types/Database/LimitMax";

const router: ExpressRouter = Express.getRouter();

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

export function verifyGatewayCallbackSignature(data: {
  rawBody: string;
  signatureHeader: string | undefined;
  candidateSecrets: ReadonlyArray<string>;
}): boolean {
  const received: string = (data.signatureHeader || "").trim();

  if (!received.startsWith("sha256=")) {
    return false;
  }

  for (const secret of data.candidateSecrets) {
    const expected: string =
      "sha256=" +
      crypto
        .createHmac("sha256", secret)
        .update(data.rawBody, "utf8")
        .digest("hex");

    if (
      received.length === expected.length &&
      crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
    ) {
      return true;
    }
  }

  return false;
}

export function mapGatewaySmsStatus(rawStatus: unknown): SmsStatus | null {
  if (typeof rawStatus !== "string") {
    return null;
  }

  switch (rawStatus.trim().toLowerCase()) {
    case "delivered":
      return SmsStatus.Delivered;
    case "undelivered":
    case "rejected":
    case "expired":
      return SmsStatus.Undelivered;
    case "failed":
    case "error":
      return SmsStatus.Failed;
    case "sent":
    case "queued":
    case "accepted":
      return SmsStatus.Sent;
    default:
      return null;
  }
}

export function mapGatewayCallStatus(rawStatus: unknown): {
  callStatus: CallStatus;
  deliveryStatus: NotificationDeliveryStatus;
  notificationStatus: UserNotificationStatus;
} | null {
  if (typeof rawStatus !== "string") {
    return null;
  }

  switch (rawStatus.trim().toLowerCase()) {
    case "answered":
    case "completed":
    case "success":
      return {
        callStatus: CallStatus.Success,
        deliveryStatus: NotificationDeliveryStatus.Answered,
        notificationStatus: UserNotificationStatus.Sent,
      };
    case "no-answer":
    case "no_answer":
    case "missed":
    case "unanswered":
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
    case "voicemail":
    case "machine":
      return {
        callStatus: CallStatus.Voicemail,
        deliveryStatus: NotificationDeliveryStatus.NotAnswered,
        notificationStatus: UserNotificationStatus.NotAnswered,
      };
    case "failed":
    case "error":
      return {
        callStatus: CallStatus.Error,
        deliveryStatus: NotificationDeliveryStatus.Failed,
        notificationStatus: UserNotificationStatus.Error,
      };
    default:
      return null;
  }
}

async function getCandidateGatewaySecrets(data: {
  projectId?: ObjectID | undefined;
  kind: TwilioMessageKind;
}): Promise<Array<string>> {
  const secrets: Array<string> = [];

  const legacyGateway: CallAndSmsGateway | null = await getCallAndSmsGateway();

  if (legacyGateway && typeof legacyGateway.secret === "string") {
    secrets.push(legacyGateway.secret);
  }

  const channelProvider: ResolvedCallAndSmsProviderConfig | null =
    await getGlobalChannelProviderConfig(data.kind);

  if (
    channelProvider?.providerType === CallAndSmsProviderType.Gateway &&
    channelProvider.gateway &&
    typeof channelProvider.gateway.secret === "string"
  ) {
    secrets.push(channelProvider.gateway.secret);
  }

  if (data.projectId) {
    const projectConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: {
          projectId: data.projectId,
          providerType: CallAndSmsProviderType.Gateway,
        },
        select: {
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

      if (typeof parsed["secret"] === "string") {
        secrets.push(parsed["secret"]);
      }
    }
  }

  return secrets;
}

/*
 * POST /call-and-sms-gateway/test - a test of the server's SMS and call
 * gateway as saved, from inside the cluster only (CallAndSmsGatewayTest,
 * for a master admin's Send test). The gateway's URL and secret are read
 * here. Answers how it went, whether or not it was delivered, so the test
 * can say so.
 */
router.post(
  "/test",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const result: CallAndSmsGatewayResult =
        await CallAndSmsGatewayService.sendTest();

      return Response.sendJsonObjectResponse(req, res, {
        ok: result.ok,
        statusCode: result.statusCode || null,
        message: result.message,
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /call-and-sms-gateway/status-callback/:channel/:logId/:token
 *
 * Optional delivery/call outcome callback from a customer's SMS & Call
 * Gateway. Authenticated with two locks:
 *   1. Constant-time URL statusCallbackToken matched against the log row.
 *   2. HMAC-SHA256 X-OneUptime-Signature keyed with the gateway's secret.
 */
router.post(
  "/status-callback/:channel/:logId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const channelParam: string = (req.params["channel"] || "")
        .toString()
        .trim()
        .toLowerCase();
      const logIdRaw: string = (req.params["logId"] || "").toString().trim();
      const token: string = (req.params["token"] || "").toString();

      if (channelParam !== "sms" && channelParam !== "call") {
        res.status(400).send("Invalid channel");
        return;
      }

      let logId: ObjectID;

      try {
        logId = new ObjectID(logIdRaw);
      } catch {
        res.status(200).send("OK");
        return;
      }

      const rawBody: string =
        typeof (req as unknown as { rawBody?: string }).rawBody === "string"
          ? (req as unknown as { rawBody: string }).rawBody
          : JSON.stringify(req.body || {});
      const signatureHeader: string | undefined =
        typeof req.headers["x-oneuptime-signature"] === "string"
          ? req.headers["x-oneuptime-signature"]
          : undefined;
      const body: JSONObject = (req.body || {}) as JSONObject;

      if (channelParam === "sms") {
        const smsLog: SmsLog | null = await SmsLogService.findOneById({
          id: logId,
          select: {
            _id: true,
            projectId: true,
            status: true,
            statusCallbackToken: true,
            userOnCallLogTimelineId: true,
            createdAt: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (!smsLog) {
          res.status(200).send("OK");
          return;
        }

        if (
          !smsLog.statusCallbackToken ||
          !isStatusCallbackTokenValid(smsLog.statusCallbackToken, token)
        ) {
          res.status(403).send("Forbidden");
          return;
        }

        const secrets: Array<string> = await getCandidateGatewaySecrets({
          projectId: smsLog.projectId,
          kind: TwilioMessageKind.SMS,
        });

        if (
          !verifyGatewayCallbackSignature({
            rawBody,
            signatureHeader,
            candidateSecrets: secrets,
          })
        ) {
          res.status(403).send("Forbidden");
          return;
        }

        const nextStatus: SmsStatus | null = mapGatewaySmsStatus(
          body["status"],
        );

        if (!nextStatus) {
          res.status(200).send("OK");
          return;
        }

        if (
          smsLog.status &&
          FINAL_SMS_STATUSES.includes(smsLog.status) &&
          !FINAL_SMS_STATUSES.includes(nextStatus)
        ) {
          res.status(200).send("OK");
          return;
        }

        const statusMessage: string =
          typeof body["statusMessage"] === "string" &&
          body["statusMessage"].trim()
            ? body["statusMessage"].trim()
            : `Gateway reported SMS status: ${nextStatus}.`;
        const errorCode: string | undefined =
          typeof body["errorCode"] === "string" && body["errorCode"].trim()
            ? body["errorCode"].trim()
            : undefined;

        await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
          id: logId,
          data: {
            status: nextStatus,
            statusMessage,
            ...(errorCode ? { errorCode } : {}),
          },
          expectedData: {
            status: smsLog.status!,
          },
        });

        if (FINAL_SMS_STATUSES.includes(nextStatus)) {
          NotificationDeliveryMetrics.recordDelivery({
            channel: NotificationDeliveryChannel.SMS,
            provider: NotificationDeliveryProvider.SmsAndCallGateway,
            providerConfig: getProviderConfigOfCallback(req.query),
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

        res.status(200).send("OK");
        return;
      }

      // Call status callback
      const callLog: CallLog | null = await CallLogService.findOneById({
        id: logId,
        select: {
          _id: true,
          projectId: true,
          status: true,
          statusCallbackToken: true,
          userOnCallLogTimelineId: true,
          createdAt: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!callLog) {
        res.status(200).send("OK");
        return;
      }

      if (
        !callLog.statusCallbackToken ||
        !isStatusCallbackTokenValid(callLog.statusCallbackToken, token)
      ) {
        res.status(403).send("Forbidden");
        return;
      }

      const secrets: Array<string> = await getCandidateGatewaySecrets({
        projectId: callLog.projectId,
        kind: TwilioMessageKind.Call,
      });

      if (
        !verifyGatewayCallbackSignature({
          rawBody,
          signatureHeader,
          candidateSecrets: secrets,
        })
      ) {
        res.status(403).send("Forbidden");
        return;
      }

      const mapped: {
        callStatus: CallStatus;
        deliveryStatus: NotificationDeliveryStatus;
        notificationStatus: UserNotificationStatus;
      } | null = mapGatewayCallStatus(body["status"]);

      if (!mapped) {
        res.status(200).send("OK");
        return;
      }

      if (callLog.status && !isCallStatusBeforeAnOutcome(callLog.status)) {
        res.status(200).send("OK");
        return;
      }

      const statusMessage: string =
        typeof body["statusMessage"] === "string" &&
        body["statusMessage"].trim()
          ? body["statusMessage"].trim()
          : `Gateway reported call status: ${mapped.callStatus}.`;
      const errorCode: string | undefined =
        typeof body["errorCode"] === "string" && body["errorCode"].trim()
          ? body["errorCode"].trim()
          : undefined;

      await CallLogService.compareAndSetColumnsByIdWithoutHooks({
        id: logId,
        data: {
          status: mapped.callStatus,
          statusMessage,
          ...(errorCode ? { errorCode } : {}),
        },
        expectedData: {
          status: callLog.status!,
        },
      });

      NotificationDeliveryMetrics.recordDelivery({
        channel: NotificationDeliveryChannel.Call,
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        providerConfig: getProviderConfigOfCallback(req.query),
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

      res.status(200).send("OK");
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
