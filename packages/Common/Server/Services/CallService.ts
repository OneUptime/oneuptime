import { AppApiHostname } from "../EnvironmentConfig";
import ClusterKeyAuthorization from "../Middleware/ClusterKeyAuthorization";
import BaseService from "./BaseService";
import EmptyResponseData from "../../Types/API/EmptyResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import Protocol from "../../Types/API/Protocol";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import CallRequest from "../../Types/Call/CallRequest";
import TwilioConfig from "../../Types/CallAndSMS/TwilioConfig";
import TwilioConfigJSON from "../../Types/CallAndSMS/TwilioConfigJSON";
import { ResolvedCallAndSmsProviderConfig } from "../../Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsConfigJSON from "../../Types/CallAndSMS/CallAndSmsConfigJSON";
import ProjectCallSMSConfigService from "./ProjectCallSMSConfigService";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import API from "../../Utils/API";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import BlockedProjectNotifications from "../Utils/Notification/BlockedProjectNotifications";
import { getNotificationServiceRetryOptions } from "../Utils/Notification/NotificationServiceRetry";
import { NotificationDeliveryChannel } from "../Utils/Telemetry/NotificationDeliveryMetrics";
import InProcessNotificationApi, {
  NotificationApiAnswer,
} from "../Utils/Notification/InProcessNotificationApi";

// How long the notification service has to take one.
const CALL_SEND_TIMEOUT_IN_MS: number = 30_000;

export class CallService extends BaseService {
  public constructor() {
    super();
  }

  @CaptureSpan()
  public async makeCall(
    callRequest: CallRequest,
    options: {
      projectId?: ObjectID | undefined; // project id for sms log
      isSensitive?: boolean; // if true, message will not be logged
      userOnCallLogTimelineId?: ObjectID | undefined;
      customTwilioConfig?: TwilioConfig | undefined;
      customProviderConfig?: ResolvedCallAndSmsProviderConfig | undefined;
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
      alertEpisodeId?: ObjectID | undefined;
      incidentEpisodeId?: ObjectID | undefined;
      monitorId?: ObjectID | undefined;
      scheduledMaintenanceId?: ObjectID | undefined;
      statusPageId?: ObjectID | undefined;
      statusPageAnnouncementId?: ObjectID | undefined;
      userId?: ObjectID | undefined;
      // On-call policy related fields
      onCallPolicyId?: ObjectID | undefined;
      onCallPolicyEscalationRuleId?: ObjectID | undefined;
      teamId?: ObjectID | undefined;
      onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
      onCallScheduleId?: ObjectID | undefined;
    },
  ): Promise<HTTPResponse<EmptyResponseData>> {
    // A project a master admin blocked sends nothing (BlockedProjectNotifications).
    const blockedProjectRefusal: HTTPErrorResponse | null =
      await BlockedProjectNotifications.getRefusal({
        channel: "Call",
        deliveryChannel: NotificationDeliveryChannel.Call,
        projectId: options.projectId,
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
      });

    if (blockedProjectRefusal) {
      return blockedProjectRefusal;
    }

    const customProviderConfig: ResolvedCallAndSmsProviderConfig | undefined =
      options.customProviderConfig ||
      (options.projectId &&
      !options.statusPageId &&
      !options.customTwilioConfig &&
      typeof ProjectCallSMSConfigService.getProjectDefaultNonTwilioProviderConfig ===
        "function"
        ? await ProjectCallSMSConfigService.getProjectDefaultNonTwilioProviderConfig(
            options.projectId,
            TwilioMessageKind.Call,
          )
        : undefined);

    const body: JSONObject = {
      callRequest: callRequest,
      projectId: options.projectId?.toString(),
      isSensitive: options.isSensitive,
      userOnCallLogTimelineId: options.userOnCallLogTimelineId?.toString(),
      // Its numbers as arrays, which the Notification service reads back.
      customTwilioConfig: options.customTwilioConfig
        ? TwilioConfigJSON.toJSON(options.customTwilioConfig)
        : undefined,
      customProviderConfig: customProviderConfig
        ? CallAndSmsConfigJSON.toJSON(customProviderConfig)
        : undefined,
      incidentId: options.incidentId?.toString(),
      alertId: options.alertId?.toString(),
      alertEpisodeId: options.alertEpisodeId?.toString(),
      monitorId: options.monitorId?.toString(),
      scheduledMaintenanceId: options.scheduledMaintenanceId?.toString(),
      statusPageId: options.statusPageId?.toString(),
      statusPageAnnouncementId: options.statusPageAnnouncementId?.toString(),
      userId: options.userId?.toString(),
      onCallPolicyId: options.onCallPolicyId?.toString(),
      onCallPolicyEscalationRuleId:
        options.onCallPolicyEscalationRuleId?.toString(),
      teamId: options.teamId?.toString(),
      onCallDutyPolicyExecutionLogTimelineId:
        options.onCallDutyPolicyExecutionLogTimelineId?.toString(),
      onCallScheduleId: options.onCallScheduleId?.toString(),
    };

    /*
     * Handed to the route without a request where this process serves it
     * (InProcessNotificationApi, #12335); posted to it everywhere else.
     */
    const answeredInProcess: NotificationApiAnswer | null =
      await InProcessNotificationApi.post({
        route: "/api/notification/call/make-call",
        body: body,
        timeoutInMs: CALL_SEND_TIMEOUT_IN_MS,
      });

    if (answeredInProcess) {
      return answeredInProcess;
    }

    return await API.post<EmptyResponseData>({
      url: new URL(
        Protocol.HTTP,
        AppApiHostname,
        new Route("/api/notification/call/make-call"),
      ),
      data: body,
      headers: {
        ...ClusterKeyAuthorization.getClusterKeyHeaders(),
      },
      options: {
        // Sent again only when nothing can have been sent (NotificationServiceRetry).
        ...getNotificationServiceRetryOptions(),
        timeout: CALL_SEND_TIMEOUT_IN_MS,
        sameServerRedirectsOnly: true,
      },
    });
  }
}

export default new CallService();
