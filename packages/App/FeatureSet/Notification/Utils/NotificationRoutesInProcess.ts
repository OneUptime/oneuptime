import { makeCallOfRequestBody } from "../API/Call";
import { sendMailOfRequestBody } from "../API/Mail";
import { sendSmsOfRequestBody } from "../API/SMS";
import { sendTelegramOfRequestBody } from "../API/Telegram";
import { sendWebhookOfRequestBody } from "../API/Webhook";
import { sendWhatsAppOfRequestBody } from "../API/WhatsApp";
import InProcessNotificationApi, {
  NotificationApiHandler,
} from "Common/Server/Utils/Notification/InProcessNotificationApi";

/*
 * The routes OneUptime's own code posts every notification to, by the path
 * its callers post to (Common's MailService, SmsService, CallService,
 * WhatsAppService, TelegramService and WebhookService), each with the
 * handler its route runs (#12335).
 */
export interface NotificationRouteInProcess {
  route: string;
  handler: NotificationApiHandler;
}

export const NOTIFICATION_ROUTES_IN_PROCESS: ReadonlyArray<NotificationRouteInProcess> =
  [
    { route: "/api/notification/email/send", handler: sendMailOfRequestBody },
    { route: "/api/notification/sms/send", handler: sendSmsOfRequestBody },
    {
      route: "/api/notification/call/make-call",
      handler: makeCallOfRequestBody,
    },
    {
      route: "/api/notification/whatsapp/send",
      handler: sendWhatsAppOfRequestBody,
    },
    {
      route: "/api/notification/telegram/send",
      handler: sendTelegramOfRequestBody,
    },
    {
      route: "/api/notification/webhook/send",
      handler: sendWebhookOfRequestBody,
    },
  ];

export default class NotificationRoutesInProcess {
  /*
   * Serves those routes in this process too: a notification this process's
   * own workers send is handed to its route without a request
   * (InProcessNotificationApi). Called as the notification feature set
   * starts, so only a process that serves the API over HTTP serves it here.
   */
  public static serve(): void {
    for (const served of NOTIFICATION_ROUTES_IN_PROCESS) {
      InProcessNotificationApi.serve(served.route, served.handler);
    }
  }
}
