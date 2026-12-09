import MailService from "../Services/MailService";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import { readEmailAttachments } from "Common/Types/Email/EmailAttachment";
import EmailMessage from "Common/Types/Email/EmailMessage";
import {
  readEmailAddress,
  readEmailAddresses,
} from "Common/Types/Email/EmailRecipients";
import EmailServer from "Common/Types/Email/EmailServer";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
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
 * What /send does with the email it is posted. Where this process serves the
 * route, Common's MailService hands it here without a request
 * (InProcessNotificationApi, served from Notification/Index.ts, #12335).
 */
export const sendMailOfRequestBody: (
  body: JSONObject,
) => Promise<void> = async (body: JSONObject): Promise<void> => {
  const mail: EmailMessage = {
    templateType: body["templateType"] as EmailTemplateType,
    toEmail: new Email(body["toEmail"] as string),
    subject: body["subject"] as string,
    isSubjectLiteral: body["isSubjectLiteral"] === true,
    vars: body["vars"] as Dictionary<string>,
    body: (body["body"] as string) || "",
    // The language its own words are in (EmailLanguage); English when none.
    language:
      typeof body["language"] === "string"
        ? (body["language"] as string)
        : undefined,
    /*
     * The subject the project's email log keeps instead of the one sent
     * (EmailEnvelope.projectLogSubject, #9897); the one sent when none.
     */
    projectLogSubject:
      typeof body["projectLogSubject"] === "string"
        ? (body["projectLogSubject"] as string)
        : undefined,
    /*
     * Who is copied, and where a reply goes (Give Feedback, #8893):
     * only addresses that are one mailbox each (EmailRecipients).
     */
    ccEmails: readEmailAddresses(body["ccEmails"]),
    replyToEmail: readEmailAddress(body["replyToEmail"]),
    /*
     * The files sent with it (a cost report's CSV, #11009): only small
     * text files of the kinds OneUptime writes (EmailAttachment).
     */
    attachments: readEmailAttachments(body["attachments"]),
  };

  let mailServer: EmailServer | undefined = undefined;

  if (hasMailServerSettingsInBody(body)) {
    mailServer = MailService.getEmailServer(body);
  }

  await MailService.send(mail, {
    projectId: body["projectId"]
      ? new ObjectID(body["projectId"] as string)
      : undefined,
    emailServer: mailServer,
    /*
     * Posted as text, as every id here is: read as an id, which the email's
     * row keeps too (EmailLog.userOnCallLogTimelineId, #13086).
     */
    userOnCallLogTimelineId: body["userOnCallLogTimelineId"]
      ? new ObjectID(body["userOnCallLogTimelineId"].toString())
      : undefined,
    incidentId: body["incidentId"]
      ? new ObjectID(body["incidentId"].toString())
      : undefined,
    alertId: body["alertId"]
      ? new ObjectID(body["alertId"].toString())
      : undefined,
    scheduledMaintenanceId: body["scheduledMaintenanceId"]
      ? new ObjectID(body["scheduledMaintenanceId"].toString())
      : undefined,
    statusPageId: body["statusPageId"]
      ? new ObjectID(body["statusPageId"].toString())
      : undefined,
    statusPageAnnouncementId: body["statusPageAnnouncementId"]
      ? new ObjectID(body["statusPageAnnouncementId"].toString())
      : undefined,
    userId: body["userId"]
      ? new ObjectID(body["userId"].toString())
      : undefined,
    onCallPolicyId: body["onCallPolicyId"]
      ? new ObjectID(body["onCallPolicyId"].toString())
      : undefined,
    onCallPolicyEscalationRuleId: body["onCallPolicyEscalationRuleId"]
      ? new ObjectID(body["onCallPolicyEscalationRuleId"].toString())
      : undefined,
    onCallDutyPolicyExecutionLogTimelineId: body[
      "onCallDutyPolicyExecutionLogTimelineId"
    ]
      ? new ObjectID(body["onCallDutyPolicyExecutionLogTimelineId"].toString())
      : undefined,
    onCallScheduleId: body["onCallScheduleId"]
      ? new ObjectID(body["onCallScheduleId"].toString())
      : undefined,
    teamId: body["teamId"]
      ? new ObjectID(body["teamId"].toString())
      : undefined,
  });
};

router.post(
  "/send",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      await sendMailOfRequestBody(req.body);

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

type HasMailServerSettingsInBody = (body: JSONObject) => boolean;

const hasMailServerSettingsInBody: HasMailServerSettingsInBody = (
  body: JSONObject,
): boolean => {
  return (
    body &&
    Object.keys(body).filter((key: string) => {
      return key.startsWith("SMTP_");
    }).length > 0
  );
};

export default router;
