import MailService from "../../Services/MailService";
import PushNotificationService from "../../Services/PushNotificationService";
import SmsService from "../../Services/SmsService";
import PushNotificationUtil from "../PushNotificationUtil";
import ServerAlertLinks from "./ServerAlertLinks";
import MasterAdminRecipients, {
  MasterAdminDevices,
  MasterAdminRecipient,
  PushDevice,
} from "./MasterAdminRecipients";
import EmptyResponseData from "../../../Types/API/EmptyResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Email from "../../../Types/Email";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import Phone from "../../../Types/Phone";
import SafeHtml from "../../../Types/SafeHtml";
import PushDeviceType from "../../../Types/PushNotification/PushDeviceType";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SERVER_ALERT_NOT_SENT_REASONS } from "../../../Types/ServerSending/ServerAlertsAnswer";

/*
 * HOW AN OUTAGE NOTIFICATION IS SENT, THROUGH EACH WAY.
 *
 * The job (Workers/Jobs/ServerAlerts) and the Outage Notifications card's
 * Send Test (POST /global-config/server-alerts/test, #12787) send the same
 * way: a push to the master admins' own devices, an SMS to the number they
 * gave through the server's own SMS settings, and an email through the
 * server's own email - never a project's settings, so no project sends or
 * pays for it. Each answers whether the way took the message and, when it
 * did not, what the provider or the server said: the test shows it to the
 * master admin who pressed it.
 */

export interface ServerAlertSendOutcome {
  took: boolean;
  // Why not, in the provider's or the server's words; null when it took it.
  said: string | null;
}

export const NO_MASTER_ADMIN_DEVICE: string =
  SERVER_ALERT_NOT_SENT_REASONS.noMasterAdminDevice;

const NO_REASON: string = SERVER_ALERT_NOT_SENT_REASONS.noReason;

const getErrorText: (error: unknown) => string = (error: unknown): string => {
  const text: string =
    error instanceof Error ? error.message : String(error || "");

  return text.trim() || NO_REASON;
};

const toOutcome: (
  response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse,
) => ServerAlertSendOutcome = (
  response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse,
): ServerAlertSendOutcome => {
  if (response instanceof HTTPErrorResponse) {
    return { took: false, said: response.message || NO_REASON };
  }

  if (response.isFailure()) {
    return { took: false, said: NO_REASON };
  }

  return { took: true, said: null };
};

export default class ServerAlertSending {
  // A push to every device a master admin signed in to the OneUptime app on.
  public static async push(data: {
    title: string;
    body: string;
    tag: string;
    /*
     * The page it opens, a path of this server (#12790): OneUptime
     * Health, or the page of the finding it tells of. Left out, OneUptime
     * Health.
     */
    clickAction?: string | undefined;
  }): Promise<ServerAlertSendOutcome> {
    const masterAdmins: Array<MasterAdminRecipient> =
      await MasterAdminRecipients.readMasterAdmins();
    const devices: MasterAdminDevices =
      await MasterAdminRecipients.readDevices(masterAdmins);

    if (devices.devices === 0) {
      return { took: false, said: NO_MASTER_ADMIN_DEVICE };
    }

    const message: PushNotificationMessage =
      PushNotificationUtil.createGenericNotification({
        title: data.title,
        body: data.body,
        clickAction: data.clickAction || ServerAlertLinks.getHealthPath(),
        tag: data.tag,
        requireInteraction: false,
      });

    const results: Array<PromiseSettledResult<void>> = await Promise.allSettled(
      Array.from(devices.byType.entries()).map(
        ([deviceType, typeDevices]: [
          PushDeviceType,
          Array<PushDevice>,
        ]): Promise<void> => {
          return PushNotificationService.sendPushNotification(
            { devices: typeDevices, message, deviceType },
            { isSensitive: false },
          );
        },
      ),
    );

    if (
      results.some((result: PromiseSettledResult<void>): boolean => {
        return result.status === "fulfilled";
      })
    ) {
      return { took: true, said: null };
    }

    const refused: PromiseRejectedResult | undefined = results.find(
      (result: PromiseSettledResult<void>): result is PromiseRejectedResult => {
        return result.status === "rejected";
      },
    );

    return {
      took: false,
      said: refused ? getErrorText(refused.reason) : NO_REASON,
    };
  }

  // An SMS through the server's own SMS settings.
  public static async sms(data: {
    to: Phone;
    text: string;
  }): Promise<ServerAlertSendOutcome> {
    try {
      return toOutcome(
        await SmsService.sendSms(
          { to: data.to, message: data.text },
          {
            /*
             * The server's own Twilio account: a message about the server
             * to its master admins, which no project sends or pays for -
             * so it passes no project's config and names no project.
             */
            customTwilioConfig: undefined,
            isSensitive: false,
            failIfNotSent: true,
          },
        ),
      );
    } catch (err) {
      return { took: false, said: getErrorText(err) };
    }
  }

  /*
   * An email through the server's own email. Its template takes the body as
   * HTML, and a body names what the server holds - a probe's, a replica's or
   * a channel's name - so it goes in as text, escaped, each of its lines a
   * line (the weekly health digest's, #12801).
   */
  public static async email(data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<ServerAlertSendOutcome> {
    try {
      return toOutcome(
        await MailService.sendMail({
          toEmail: data.to,
          subject: data.title,
          isSubjectLiteral: true,
          templateType: EmailTemplateType.SimpleMessage,
          vars: {
            subject: data.title,
            message: SafeHtml.escape(data.body).replace(/\r?\n/g, "<br>\n"),
          },
        }),
      );
    } catch (err) {
      return { took: false, said: getErrorText(err) };
    }
  }
}
