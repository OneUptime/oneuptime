import { getProviderDeliveryStatusMessage } from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import SmsService from "../Services/SmsService";
import { processAwsSmsStatusCallback } from "../Providers/Aws/AwsDeliveryCallback";
import { processTelnyxSmsStatusCallback } from "../Providers/Telnyx/TelnyxDeliveryCallback";
import { processVonageSmsStatusCallback } from "../Providers/Vonage/VonageDeliveryCallback";
import { processPlivoSmsStatusCallback } from "../Providers/Plivo/PlivoDeliveryCallback";
import { processAzureEventGridSmsWebhook } from "../Providers/AzureAcs/AzureAcsEventCallback";
import { processSinchSmsStatusCallback } from "../Providers/Sinch/SinchDeliveryCallback";
import { isStatusCallbackTokenValid } from "../Utils/StatusCallbackToken";
import { getProviderConfigOfCallback } from "../Utils/StatusCallbackProviderConfig";
import ServerDeliveryReports from "../Utils/ServerDeliveryReports";
import {
  findTwilioAccountThatSigned,
  TwilioSignatureCheck,
} from "Common/Server/Utils/TwilioWebhookSignature";
import TwilioCallbackRefusalLog, {
  TwilioCallbackKind,
} from "Common/Server/Utils/TwilioCallbackRefusalLog";
import TwilioCallbackHealth from "Common/Server/Utils/TwilioCallbackHealth";
import { WebhookRequest } from "Common/Types/Call/CallProvider";
import { recordProviderReport } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import Select from "Common/Server/Types/Database/Select";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonSource,
} from "Common/Types/NotificationDelivery/NotificationDeliveryReason";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import TwilioConfigJSON from "Common/Types/CallAndSMS/TwilioConfigJSON";
import CallAndSmsConfigJSON from "Common/Types/CallAndSMS/CallAndSmsConfigJSON";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import TwilioPhoneNumbers, {
  TEST_SEND_FROM_PHONE_NUMBER_FIELD,
} from "Common/Types/CallAndSMS/TwilioPhoneNumbers";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import TwilioConfigUses, {
  TwilioConfigUse,
} from "Common/Types/CallAndSMS/TwilioConfigUse";
import { PROJECT_TWILIO_CONFIG_SELECT } from "Common/Server/Utils/TwilioConfigSelect";
import TwilioSendError from "../Utils/TwilioSendError";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import CommonAPI from "Common/Server/API/CommonAPI";
import TestSendAccess, {
  TestSendCaller,
} from "Common/Server/API/TestSendAccess";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";

const router: ExpressRouter = Express.getRouter();

/*
 * What /send does with the SMS it is posted. Where this process serves the
 * route, Common's SmsService hands it here without a request
 * (InProcessNotificationApi, served from Notification/Index.ts, #12335).
 */
export const sendSmsOfRequestBody: (
  requestBody: JSONObject,
) => Promise<void> = async (requestBody: JSONObject): Promise<void> => {
  const body: JSONObject = JSONFunctions.deserialize(requestBody);

  await SmsService.sendSms(body["to"] as Phone, body["message"] as string, {
    projectId: body["projectId"] as ObjectID,
    isSensitive: (body["isSensitive"] as boolean) || false,
    userOnCallLogTimelineId:
      (body["userOnCallLogTimelineId"] as ObjectID) || undefined,
    // Read back with its numbers as lists (TwilioConfigJSON).
    customTwilioConfig: TwilioConfigJSON.fromJSON(body["customTwilioConfig"]),
    customProviderConfig: CallAndSmsConfigJSON.fromJSON(
      body["customProviderConfig"],
    ),
    incidentId: (body["incidentId"] as ObjectID) || undefined,
    alertId: (body["alertId"] as ObjectID) || undefined,
    scheduledMaintenanceId:
      (body["scheduledMaintenanceId"] as ObjectID) || undefined,
    statusPageId: (body["statusPageId"] as ObjectID) || undefined,
    statusPageAnnouncementId:
      (body["statusPageAnnouncementId"] as ObjectID) || undefined,
    userId: (body["userId"] as ObjectID) || undefined,
    onCallPolicyId: (body["onCallPolicyId"] as ObjectID) || undefined,
    onCallPolicyEscalationRuleId:
      (body["onCallPolicyEscalationRuleId"] as ObjectID) || undefined,
    onCallDutyPolicyExecutionLogTimelineId:
      (body["onCallDutyPolicyExecutionLogTimelineId"] as ObjectID) || undefined,
    onCallScheduleId: (body["onCallScheduleId"] as ObjectID) || undefined,
    teamId: (body["teamId"] as ObjectID) || undefined,
    // Only a real yes: an SMS not sent then answers with an error.
    failIfNotSent: body["failIfNotSent"] === true,
  });
};

router.post(
  "/send",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      await sendSmsOfRequestBody(req.body);

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * What the delivery-status callback reads of an SMS log: its project too,
 * whose Twilio configs - with the server's own account - are the accounts
 * that may have signed the callback.
 */
export const SMS_LOG_STATUS_CALLBACK_SELECT: Select<SmsLog> = {
  _id: true,
  projectId: true,
  status: true,
  statusCallbackToken: true,
  userOnCallLogTimelineId: true,
  createdAt: true,
};

/*
 * How many times a callback writes its status when the log keeps changing
 * under it: each try reads the log again, and another callback that wrote
 * first has decided what this one finds.
 */
export const MAX_STATUS_WRITE_ATTEMPTS: number = 3;

const FINAL_SMS_STATUSES: ReadonlyArray<SmsStatus> = [
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

/*
 * Whether a status a callback brings is older than the log's: one still on
 * the way (Sending, Sent) after the SMS reached a final one.
 */
export function isStaleSmsStatus(data: {
  current: SmsStatus | null | undefined;
  next: SmsStatus;
}): boolean {
  return Boolean(
    data.current &&
      FINAL_SMS_STATUSES.includes(data.current) &&
      !FINAL_SMS_STATUSES.includes(data.next),
  );
}

/*
 * Twilio delivery-status callback. Configured as the `statusCallback` URL on each
 * outbound message in SmsService. This is a public webhook (Twilio is unauthenticated),
 * so it is held to two locks - never to user/cluster auth: the unguessable per-message
 * token embedded in the URL, which says which SMS it is about, and Twilio's signature
 * (X-Twilio-Signature), made with the auth token of the account the SMS went out on -
 * the project's own Twilio config, or the OneUptime server's (TwilioWebhookSignature).
 * The token travels in a URL - Twilio's request logs, a proxy's access log, a
 * screenshot of the Twilio console - so alone it no longer writes a delivery report: a
 * request that fails either lock is refused (403), leaves the log as it was, and is
 * logged with why. It only advances the delivery status of the single referenced SMS log.
 *
 * A failure to read or write - the database's - is answered with a 5xx (next(err)),
 * which the URL asks Twilio to send again on (StatusCallbackRetry): every write here
 * is a compare-and-set and an SMS is counted once, so a callback sent again is safe.
 */
router.post(
  "/status-callback/:smsLogId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const smsLogId: string = req.params["smsLogId"] as string;
      const token: string = req.params["token"] as string;

      if (!smsLogId || !token || !ObjectID.isValidUUID(smsLogId)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid status callback URL"),
        );
      }

      const smsLog: SmsLog | null = await SmsLogService.findOneById({
        id: new ObjectID(smsLogId),
        select: SMS_LOG_STATUS_CALLBACK_SELECT,
        props: {
          isRoot: true,
        },
      });

      /*
       * Unknown id — a forged request or a log already pruned by retention. Acknowledge
       * with 200 so the provider does not retry, but do not act on it.
       */
      if (!smsLog) {
        logger.warn(`SMS status callback for unknown log: ${smsLogId}`);
        return Response.sendEmptySuccessResponse(req, res);
      }

      // The per-message token in the URL: which SMS it is about.
      if (
        !smsLog.statusCallbackToken ||
        !isStatusCallbackTokenValid(token, smsLog.statusCallbackToken)
      ) {
        logger.warn(
          `SMS status callback with invalid token for log: ${smsLogId}`,
        );
        res.status(403).send("Forbidden");
        return;
      }

      // Twilio's signature, by the account the SMS went out on.
      const signed: TwilioSignatureCheck = await findTwilioAccountThatSigned({
        request: req as unknown as WebhookRequest,
        projectId: smsLog.projectId,
        urlSecrets: [token],
      });

      if (!signed.account) {
        TwilioCallbackRefusalLog.record({
          kind: TwilioCallbackKind.SmsStatus,
          callback: `the SMS status callback for log ${smsLogId}`,
          reason: signed.refusalReason,
        });
        res.status(403).send("Forbidden");
        return;
      }

      // Twilio's callbacks reach this server, for OneUptime Health (#12940).
      TwilioCallbackHealth.recordAccepted(TwilioCallbackKind.SmsStatus);

      const providerStatus: string =
        (req.body["MessageStatus"] as string) ||
        (req.body["SmsStatus"] as string) ||
        "";

      const mappedStatus: SmsStatus | null =
        SmsService.mapProviderStatusToSmsStatus(providerStatus);

      // A status we don't track (e.g. inbound "received"). Acknowledge and ignore.
      if (!mappedStatus) {
        return Response.sendEmptySuccessResponse(req, res);
      }

      const errorCode: string | undefined = req.body["ErrorCode"]
        ? String(req.body["ErrorCode"])
        : undefined;
      const messageSid: string | undefined = req.body["MessageSid"]
        ? String(req.body["MessageSid"])
        : undefined;

      const statusMessage: string = getProviderDeliveryStatusMessage({
        status: mappedStatus,
        messageId: messageSid,
        errorCode: errorCode,
      });

      /*
       * Per-delivery-callback bookkeeping stamp. SmsLog has update workflows
       * disabled and no audit/realtime decorators or service update hooks,
       * so skip the full update pipeline.
       *
       * Written only while the log still says what was read, in one
       * statement: Twilio's callbacks for one message can arrive together -
       * "sent" and "delivered" a moment apart - and out of order. The one
       * that finds the log changed reads it again and decides again, so a
       * stale status never overwrites a final one, and a final status is
       * moved into once.
       */
      let current: SmsLog = smsLog;
      let isWritten: boolean = false;

      for (
        let attempt: number = 0;
        attempt < MAX_STATUS_WRITE_ATTEMPTS && !isWritten;
        attempt++
      ) {
        if (attempt > 0) {
          const latest: SmsLog | null = await SmsLogService.findOneById({
            id: smsLog.id!,
            select: SMS_LOG_STATUS_CALLBACK_SELECT,
            props: {
              isRoot: true,
            },
          });

          if (!latest) {
            return Response.sendEmptySuccessResponse(req, res);
          }

          current = latest;
        }

        /*
         * Provider callbacks can occasionally arrive out of order. Don't let a stale
         * non-terminal status (Sending/Sent) regress an already-terminal one.
         */
        if (isStaleSmsStatus({ current: current.status, next: mappedStatus })) {
          return Response.sendEmptySuccessResponse(req, res);
        }

        isWritten = await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
          id: smsLog.id!,
          data: {
            status: mappedStatus,
            statusMessage: statusMessage,
            ...(errorCode ? { errorCode: errorCode } : {}),
          },
          expectedData: {
            // A log with no status yet is expected to have none still.
            status: (current.status || null) as SmsStatus,
          },
        });
      }

      if (!isWritten) {
        logger.warn(
          `SMS status callback could not write the delivery status of log ${smsLogId}: it kept changing.`,
        );
        return Response.sendEmptySuccessResponse(req, res);
      }

      /*
       * The SMS reached its final status now: how it ended, for the
       * platform's operator - once, as only the callback that moved the log
       * into it gets here (notification.delivery.count).
       */
      const deliveryStatus: NotificationDeliveryStatus | null =
        NotificationDeliveryMetrics.getDeliveryStatusOfSms(mappedStatus);

      if (
        deliveryStatus &&
        !NotificationDeliveryMetrics.getDeliveryStatusOfSms(current.status)
      ) {
        NotificationDeliveryMetrics.recordDelivery({
          channel: NotificationDeliveryChannel.SMS,
          provider: NotificationDeliveryProvider.Twilio,
          providerConfig: getProviderConfigOfCallback(req.query),
          isOnCallPage: Boolean(current.userOnCallLogTimelineId),
          status: deliveryStatus,
          // The log is written just before the SMS is handed to Twilio.
          timeToStatusInMs: NotificationDeliveryMetrics.getMillisecondsSince(
            current.createdAt,
          ),
          // Twilio's error code, for OneUptime Health > Delivery.
          reason: NotificationDeliveryReason.of(
            NotificationDeliveryReasonSource.Twilio,
            errorCode,
          ),
          projectId: current.projectId,
        });

        /*
         * Whether the server's own SMS arrive (#12936): only an SMS of its
         * own Twilio account says so - a project's own account's are the
         * project's - and once, here, as the metric is counted.
         */
        if (
          getProviderConfigOfCallback(req.query) ===
          NotificationProviderConfig.Global
        ) {
          await ServerDeliveryReports.recordSms({
            status: mappedStatus,
            errorCode: errorCode,
            from: req.body["From"],
            to: req.body["To"],
          });
        }
      }

      /*
       * Reflect a failed delivery back onto the linked on-call timeline entry — the
       * optimistic "Sent" recorded at submit time was wrong. Only correct the optimistic
       * "Sending"/"Sent" states, in the same statement as the check; never clobber a
       * user action (Acknowledged) or an intentional Skipped (OnCallNotificationStatus).
       * The send writes the timeline only while it still says Sending, so a callback
       * that lands first is not undone by it.
       *
       * A failure Twilio sends again lands here again too - Twilio does when the
       * first was answered with an error (StatusCallbackRetry) - so a correction
       * that could not be written the first time, the database failing, is
       * written now, and one written already is not written again (issue #6874).
       *
       * A failed/undelivered on-call SMS written so may leave its escalation rule
       * with no page that can reach anybody: the timeline entry's update hook
       * looks at the rule again, and moves the policy on to its next rule at
       * once if so (OnCallUndeliveredLevel, #12945).
       */
      if (
        smsLog.userOnCallLogTimelineId &&
        SmsService.isFailureStatus(mappedStatus)
      ) {
        await recordProviderReport({
          userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
          status: UserNotificationStatus.Error,
          statusMessage: statusMessage,
        });
      }

      /*
       * A delivered SMS says so on the linked on-call timeline entry too
       * (#11525), so a person's On-Call Logs draw it Delivered, as its log
       * does (NotificationLogStatus's readPageNotificationLogStatus): Sent,
       * with the carrier's report, in place of the message's id alone.
       * Under the same rule as a failure - over Sent or Sending only - and
       * Sent once a delivery is reported, so a send that writes its result
       * after this callback (Sending only) leaves the report in place.
       */
      if (
        smsLog.userOnCallLogTimelineId &&
        mappedStatus === SmsStatus.Delivered
      ) {
        await recordProviderReport({
          userOnCallLogTimelineId: smsLog.userOnCallLogTimelineId,
          status: UserNotificationStatus.Sent,
          statusMessage: statusMessage,
        });
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/test",
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const body: JSONObject = req.body;

      const callSMSConfigId: ObjectID = new ObjectID(
        body["callSMSConfigId"] as string,
      );

      /*
       * "Send Test SMS" sends through the project's own Twilio account, so
       * it asks what every test send asks (TestSendAccess), before anything
       * is read: a signed-in member, on a credential that may make changes,
       * on the plan custom Twilio configs are sold on, who could add one -
       * team blocks counted - and a config they may read, in their own
       * project. One of another project and one that does not exist are
       * answered alike.
       */
      const caller: TestSendCaller = await TestSendAccess.assertMaySendTest({
        req: req,
        modelType: ProjectCallSMSConfig,
        record: {
          service: ProjectCallSMSConfigService,
          id: callSMSConfigId,
        },
      });

      // Read as OneUptime only now, for the credentials the send needs.
      const config: ProjectCallSMSConfig | null =
        await ProjectCallSMSConfigService.findOneById({
          id: callSMSConfigId,
          props: {
            isRoot: true,
          },
          // Its SMS numbers too: the test goes out from the one an SMS would.
          select: {
            ...PROJECT_TWILIO_CONFIG_SELECT,
            projectId: true,
          },
        });

      if (!config) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "call and sms config not found for id" + callSMSConfigId.toString(),
          ),
        );
      }

      CommonAPI.assertResourceBelongsToProject({
        resourceProjectId: config.projectId,
        projectId: caller.projectId,
      });

      const toPhone: Phone = new Phone(body["toPhone"] as string);

      if (!toPhone) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("toPhone is required"),
        );
      }

      const providerType: CallAndSmsProviderType =
        CallAndSmsProviderTypes.toProviderType(config.providerType);

      if (providerType !== CallAndSmsProviderType.Twilio) {
        const resolvedProvider: ResolvedCallAndSmsProviderConfig | undefined =
          ProjectCallSMSConfigService.toResolvedProviderConfig(
            config,
            TwilioMessageKind.SMS,
          );

        if (!resolvedProvider) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(
              `This ${CallAndSmsProviderTypes.getCapabilities(providerType).label} configuration cannot send SMS.`,
            ),
          );
        }

        await SmsService.sendSms(
          toPhone,
          "This is a test SMS from OneUptime.",
          {
            projectId: config.projectId,
            customTwilioConfig: undefined,
            customProviderConfig: resolvedProvider,
            failIfNotSent: true,
          },
        );

        return Response.sendJsonObjectResponse(req, res, {
          [TEST_SEND_FROM_PHONE_NUMBER_FIELD]:
            typeof resolvedProvider.providerConfig?.["fromNumber"] === "string"
              ? resolvedProvider.providerConfig["fromNumber"]
              : null,
        });
      }

      // if any of the twilio config is missing, we will not send make the call

      if (!config.twilioAccountSID) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("twilioAccountSID is required"),
        );
      }

      if (!config.twilioAuthToken) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("twilioAuthToken is required"),
        );
      }

      // A config used for SMS only has no number to make calls from, and needs none.
      if (
        !config.twilioPrimaryPhoneNumber &&
        TwilioConfigUses.getUse(config.usedFor) !== TwilioConfigUse.SmsOnly
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("twilioPrimaryPhoneNumber is required"),
        );
      }

      const twilioConfig: TwilioConfig | undefined =
        ProjectCallSMSConfigService.toTwilioConfig(config);

      /*
       * A config used for calls only sends no SMS (TwilioConfigUse): its
       * test says so, rather than going out through the server's own
       * account as a real SMS of its project would.
       */
      const cannotSendReason: string | null = twilioConfig
        ? TwilioPhoneNumbers.getCannotSendReason(
            twilioConfig,
            TwilioMessageKind.SMS,
          )
        : null;

      if (cannotSendReason) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(cannotSendReason),
        );
      }

      let fromPhoneNumber: Phone | null = null;

      try {
        if (!twilioConfig) {
          throw new BadDataException("twilioConfig is undefined");
        }

        /*
         * The number it goes out from - the one a real SMS to this phone
         * would go out from (TwilioPhoneNumbers) - which the dialog names.
         */
        fromPhoneNumber = TwilioPhoneNumbers.pickSenderNumber({
          config: twilioConfig,
          kind: TwilioMessageKind.SMS,
          to: toPhone,
        });

        await SmsService.sendSms(
          toPhone,
          "This is a test SMS from OneUptime.",
          {
            projectId: config.projectId,
            customTwilioConfig: twilioConfig,
            /*
             * A test the project's settings keep from going out - SMS
             * turned off in the project - says why, rather than "sent".
             */
            failIfNotSent: true,
          },
        );
      } catch (err) {
        logger.error(err, getLogAttributesFromRequest(req as RequestLike));

        /*
         * Twilio refusing the SMS says what is wrong with the config - a
         * number that cannot send SMS, a country not enabled - in words the
         * person testing it can act on (TwilioSendError), so they are passed
         * on. Anything else is not theirs to fix.
         */
        if (TwilioSendError.isActionableRefusal(err)) {
          throw err;
        }

        throw new BadDataException(
          "Failed to send test SMS. Please check the Twilio logs for more details.",
        );
      }

      return Response.sendJsonObjectResponse(req, res, {
        [TEST_SEND_FROM_PHONE_NUMBER_FIELD]: fromPhoneNumber
          ? fromPhoneNumber.toString()
          : null,
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /sms/aws-status-callback/:token
 *
 * Delivery status events from AWS End User Messaging via an Amazon SNS topic
 * (including SNS SubscriptionConfirmation handshakes). Authenticated via the
 * configured webhookVerifyToken matched in constant time.
 */
router.post(
  "/aws-status-callback/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const token: string = (req.params["token"] || "").toString();
      let body: JSONObject = {};

      if (typeof req.body === "string") {
        try {
          body = JSON.parse(req.body) as JSONObject;
        } catch {
          body = {};
        }
      } else if (req.body && typeof req.body === "object") {
        body = req.body as JSONObject;
      }

      const outcome: { statusCode: number; message: string } =
        await processAwsSmsStatusCallback({ token, body });
      res.status(outcome.statusCode).send(outcome.message);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/telnyx-status-callback/:smsLogId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const smsLogIdRaw: string = (req.params["smsLogId"] || "").toString();
      const token: string = (req.params["token"] || "").toString();
      const rawBody: string =
        typeof (req as unknown as { rawBody?: string }).rawBody === "string"
          ? (req as unknown as { rawBody: string }).rawBody
          : JSON.stringify(req.body || {});
      const signatureBase64: string | undefined =
        typeof req.headers["telnyx-signature-ed25519"] === "string"
          ? req.headers["telnyx-signature-ed25519"]
          : undefined;
      const timestampHeader: string | undefined =
        typeof req.headers["telnyx-timestamp"] === "string"
          ? req.headers["telnyx-timestamp"]
          : undefined;

      const outcome: { statusCode: number; message: string } =
        await processTelnyxSmsStatusCallback({
          query: req.query,
          smsLogIdRaw,
          token,
          rawBody,
          body: (req.body || {}) as JSONObject,
          signatureBase64,
          timestampHeader,
        });
      res.status(outcome.statusCode).send(outcome.message);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/vonage-status-callback/:smsLogId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const smsLogIdRaw: string = (req.params["smsLogId"] || "").toString();
      const token: string = (req.params["token"] || "").toString();
      const rawBody: string | undefined =
        typeof (req as unknown as { rawBody?: string }).rawBody === "string"
          ? (req as unknown as { rawBody: string }).rawBody
          : undefined;
      const authorizationHeader: string | undefined =
        typeof req.headers["authorization"] === "string"
          ? req.headers["authorization"]
          : undefined;

      const outcome: { statusCode: number; message: string } =
        await processVonageSmsStatusCallback({
          query: req.query,
          smsLogIdRaw,
          token,
          rawBody,
          body: (req.body || {}) as JSONObject,
          authorizationHeader,
        });
      res.status(outcome.statusCode).send(outcome.message);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/plivo-status-callback/:smsLogId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const smsLogIdRaw: string = (req.params["smsLogId"] || "").toString();
      const token: string = (req.params["token"] || "").toString();
      const proto: string =
        typeof req.headers["x-forwarded-proto"] === "string"
          ? req.headers["x-forwarded-proto"]
          : req.protocol || "https";
      const host: string =
        typeof req.headers["host"] === "string" ? req.headers["host"] : "";
      const fullUrl: string = host
        ? `${proto}://${host}${req.originalUrl || req.url}`
        : req.originalUrl || req.url;

      const outcome: { statusCode: number; message: string } =
        await processPlivoSmsStatusCallback({
          query: req.query,
          smsLogIdRaw,
          token,
          fullUrl,
          body: (req.body || {}) as JSONObject,
          signatureHeader:
            typeof req.headers["x-plivo-signature-v3"] === "string"
              ? req.headers["x-plivo-signature-v3"]
              : undefined,
          nonce:
            typeof req.headers["x-plivo-signature-v3-nonce"] === "string"
              ? req.headers["x-plivo-signature-v3-nonce"]
              : undefined,
        });
      res.status(outcome.statusCode).send(outcome.message);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/azure-acs-events/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const token: string = (req.params["token"] || "").toString();
      const events: Array<JSONObject> = Array.isArray(req.body)
        ? (req.body as Array<JSONObject>)
        : req.body && typeof req.body === "object"
          ? [req.body as JSONObject]
          : [];

      const outcome: {
        statusCode: number;
        jsonBody?: JSONObject | undefined;
        text?: string | undefined;
      } = await processAzureEventGridSmsWebhook({ token, events });

      if (outcome.jsonBody) {
        res.status(outcome.statusCode).json(outcome.jsonBody);
        return;
      }

      res.status(outcome.statusCode).send(outcome.text || "OK");
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/sinch-status-callback/:smsLogId/:token",
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const smsLogIdRaw: string = (req.params["smsLogId"] || "").toString();
      const token: string = (req.params["token"] || "").toString();
      const outcome: { statusCode: number; message: string } =
        await processSinchSmsStatusCallback({
          query: req.query,
          smsLogIdRaw,
          token,
          body: (req.body || {}) as JSONObject,
        });
      res.status(outcome.statusCode).send(outcome.message);
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
