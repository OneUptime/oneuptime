import { AppApiHostname } from "../EnvironmentConfig";
import ClusterKeyAuthorization from "../Middleware/ClusterKeyAuthorization";
import BaseService from "./BaseService";
import EmptyResponseData from "../../Types/API/EmptyResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import Protocol from "../../Types/API/Protocol";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import WhatsAppMessage from "../../Types/WhatsApp/WhatsAppMessage";
import API from "../../Utils/API";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import BlockedProjectNotifications from "../Utils/Notification/BlockedProjectNotifications";
import { getNotificationServiceRetryOptions } from "../Utils/Notification/NotificationServiceRetry";
import { NotificationDeliveryChannel } from "../Utils/Telemetry/NotificationDeliveryMetrics";
import InProcessNotificationApi, {
  NotificationApiAnswer,
} from "../Utils/Notification/InProcessNotificationApi";

// How long the notification service has to take one.
const WHATSAPP_SEND_TIMEOUT_IN_MS: number = 30_000;

export class WhatsAppService extends BaseService {
  public constructor() {
    super();
  }

  @CaptureSpan()
  public async sendWhatsAppMessage(
    message: WhatsAppMessage,
    options: {
      projectId?: ObjectID | undefined;
      isSensitive?: boolean | undefined;
      userOnCallLogTimelineId?: ObjectID | undefined;
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
      alertEpisodeId?: ObjectID | undefined;
      incidentEpisodeId?: ObjectID | undefined;
      monitorId?: ObjectID | undefined;
      scheduledMaintenanceId?: ObjectID | undefined;
      statusPageId?: ObjectID | undefined;
      statusPageAnnouncementId?: ObjectID | undefined;
      userId?: ObjectID | undefined;
      onCallPolicyId?: ObjectID | undefined;
      onCallPolicyEscalationRuleId?: ObjectID | undefined;
      onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
      onCallScheduleId?: ObjectID | undefined;
      teamId?: ObjectID | undefined;
    } = {},
  ): Promise<HTTPResponse<EmptyResponseData>> {
    // A project a master admin blocked sends nothing (BlockedProjectNotifications).
    const blockedProjectRefusal: HTTPErrorResponse | null =
      await BlockedProjectNotifications.getRefusal({
        channel: "WhatsApp message",
        deliveryChannel: NotificationDeliveryChannel.WhatsApp,
        projectId: options.projectId,
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
      });

    if (blockedProjectRefusal) {
      return blockedProjectRefusal;
    }

    const body: JSONObject = {
      to: message.to.toString(),
    };

    if (message.body) {
      body["body"] = message.body;
    }

    if (message.templateKey) {
      body["templateKey"] = message.templateKey;
    }

    if (message.templateVariables) {
      const templateVariables: JSONObject = {};

      for (const [key, value] of Object.entries(message.templateVariables)) {
        templateVariables[key] = value;
      }

      body["templateVariables"] = templateVariables;
    }

    if (message.templateLanguageCode) {
      body["templateLanguageCode"] = message.templateLanguageCode;
    }

    if (options.projectId) {
      body["projectId"] = options.projectId.toString();
    }

    if (options.isSensitive !== undefined) {
      body["isSensitive"] = options.isSensitive;
    }

    if (options.userOnCallLogTimelineId) {
      body["userOnCallLogTimelineId"] =
        options.userOnCallLogTimelineId.toString();
    }

    if (options.incidentId) {
      body["incidentId"] = options.incidentId.toString();
    }

    if (options.alertId) {
      body["alertId"] = options.alertId.toString();
    }

    if (options.alertEpisodeId) {
      body["alertEpisodeId"] = options.alertEpisodeId.toString();
    }

    if (options.monitorId) {
      body["monitorId"] = options.monitorId.toString();
    }

    if (options.scheduledMaintenanceId) {
      body["scheduledMaintenanceId"] =
        options.scheduledMaintenanceId.toString();
    }

    if (options.statusPageId) {
      body["statusPageId"] = options.statusPageId.toString();
    }

    if (options.statusPageAnnouncementId) {
      body["statusPageAnnouncementId"] =
        options.statusPageAnnouncementId.toString();
    }

    if (options.userId) {
      body["userId"] = options.userId.toString();
    }

    if (options.onCallPolicyId) {
      body["onCallPolicyId"] = options.onCallPolicyId.toString();
    }

    if (options.onCallPolicyEscalationRuleId) {
      body["onCallPolicyEscalationRuleId"] =
        options.onCallPolicyEscalationRuleId.toString();
    }

    if (options.onCallDutyPolicyExecutionLogTimelineId) {
      body["onCallDutyPolicyExecutionLogTimelineId"] =
        options.onCallDutyPolicyExecutionLogTimelineId.toString();
    }

    if (options.onCallScheduleId) {
      body["onCallScheduleId"] = options.onCallScheduleId.toString();
    }

    if (options.teamId) {
      body["teamId"] = options.teamId.toString();
    }

    /*
     * Handed to the route without a request where this process serves it
     * (InProcessNotificationApi, #12335); posted to it everywhere else.
     */
    const answeredInProcess: NotificationApiAnswer | null =
      await InProcessNotificationApi.post({
        route: "/api/notification/whatsapp/send",
        body: body,
        timeoutInMs: WHATSAPP_SEND_TIMEOUT_IN_MS,
      });

    if (answeredInProcess) {
      return answeredInProcess;
    }

    return await API.post<EmptyResponseData>({
      url: new URL(
        Protocol.HTTP,
        AppApiHostname,
        new Route("/api/notification/whatsapp/send"),
      ),
      data: body,
      headers: {
        ...ClusterKeyAuthorization.getClusterKeyHeaders(),
      },
      options: {
        // Sent again only when nothing can have been sent (NotificationServiceRetry).
        ...getNotificationServiceRetryOptions(),
        timeout: WHATSAPP_SEND_TIMEOUT_IN_MS,
        sameServerRedirectsOnly: true,
      },
    });
  }
}

export default new WhatsAppService();
