import WebhookService, { WebhookSendInput } from "../Services/WebhookService";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";

const router: ExpressRouter = Express.getRouter();

/*
 * What /send does with the webhook it is posted. Where this process serves
 * the route, Common's WebhookService hands it here without a request
 * (InProcessNotificationApi, served from Notification/Index.ts, #12335).
 */
export const sendWebhookOfRequestBody: (
  body: JSONObject,
) => Promise<void> = async (body: JSONObject): Promise<void> => {
  if (!body["url"]) {
    throw new BadDataException("`url` is required");
  }

  if (!body["eventType"]) {
    throw new BadDataException("`eventType` is required");
  }

  const message: WebhookSendInput = {
    url: String(body["url"]),
    eventType: String(body["eventType"]),
    payload: (body["payload"] as JSONObject) || {},
  };

  if (body["secret"]) {
    message.secret = String(body["secret"]);
  }

  /*
   * How the receiver's certificate is checked, for a step that has the
   * settings (a playbook's Send Webhook, #10440). Read as the step reads
   * them: the switch on only when exactly true.
   */
  const certificates: JSONValue | undefined = body["certificates"];

  if (
    certificates &&
    typeof certificates === "object" &&
    !Array.isArray(certificates)
  ) {
    const caCertificate: JSONValue | undefined = (certificates as JSONObject)[
      "caCertificate"
    ];

    message.certificates = {
      allowSelfSignedCertificates:
        (certificates as JSONObject)["allowSelfSignedCertificates"] === true,
      ...(typeof caCertificate === "string" && caCertificate.trim()
        ? { caCertificate: caCertificate }
        : {}),
    };
  }

  await WebhookService.sendWebhook(message, {
    projectId: body["projectId"]
      ? new ObjectID(body["projectId"] as string)
      : undefined,
    userOnCallLogTimelineId: body["userOnCallLogTimelineId"]
      ? new ObjectID(body["userOnCallLogTimelineId"] as string)
      : undefined,
    incidentId: body["incidentId"]
      ? new ObjectID(body["incidentId"] as string)
      : undefined,
    alertId: body["alertId"]
      ? new ObjectID(body["alertId"] as string)
      : undefined,
    monitorId: body["monitorId"]
      ? new ObjectID(body["monitorId"] as string)
      : undefined,
    scheduledMaintenanceId: body["scheduledMaintenanceId"]
      ? new ObjectID(body["scheduledMaintenanceId"] as string)
      : undefined,
    statusPageId: body["statusPageId"]
      ? new ObjectID(body["statusPageId"] as string)
      : undefined,
    statusPageAnnouncementId: body["statusPageAnnouncementId"]
      ? new ObjectID(body["statusPageAnnouncementId"] as string)
      : undefined,
    userId: body["userId"] ? new ObjectID(body["userId"] as string) : undefined,
    teamId: body["teamId"] ? new ObjectID(body["teamId"] as string) : undefined,
    onCallPolicyId: body["onCallPolicyId"]
      ? new ObjectID(body["onCallPolicyId"] as string)
      : undefined,
    onCallPolicyEscalationRuleId: body["onCallPolicyEscalationRuleId"]
      ? new ObjectID(body["onCallPolicyEscalationRuleId"] as string)
      : undefined,
    onCallScheduleId: body["onCallScheduleId"]
      ? new ObjectID(body["onCallScheduleId"] as string)
      : undefined,
  });
};

router.post(
  "/send",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      await sendWebhookOfRequestBody(req.body);

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
