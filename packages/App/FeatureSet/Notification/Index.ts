import BroadcastEmailAPI from "./API/BroadcastEmail";
import CallAPI from "./API/Call";
// API
import MailAPI from "./API/Mail";
import EmailEventsAPI from "./API/EmailEvents";
import SmsAPI from "./API/SMS";
import WhatsAppAPI from "./API/WhatsApp";
import TelegramAPI from "./API/Telegram";
import WebhookAPI from "./API/Webhook";
import CallAndSmsGatewayAPI from "./API/CallAndSmsGateway";
import PushRelayAPI from "./API/PushRelay";
import SMTPConfigAPI from "./API/SMTPConfig";
import ServerTestSendAPI from "./API/ServerTestSend";
import ServerAwsIdentityAPI from "./API/ServerAwsIdentity";
import PhoneNumberAPI from "./API/PhoneNumber";
import IncomingCallAPI from "./API/IncomingCall";
import SubscriberNotificationPreviewAPI from "./API/SubscriberNotificationPreview";
import NotificationRoutesInProcess from "./Utils/NotificationRoutesInProcess";
import NotificationProcessHooks from "./ProcessHooks";
import "./Utils/Handlebars";
import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import SubscriberNotificationPreview from "Common/Types/StatusPage/SubscriberNotificationPreview";
import { SERVER_TEST_SEND_ROUTE } from "Common/Types/ServerSetup/ServerTestSend";
import { SERVER_AWS_IDENTITY_ROUTE } from "Common/Types/Email/ServerAwsIdentity";
import { EMAIL_EVENTS_ROUTE } from "Common/Types/Email/EmailEvents";
import "ejs";

const NotificationFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    const APP_NAME: string = "api/notification";
    const app: ExpressApplication = Express.getExpressApp();

    /*
     * Before any route: the status page logos the emails carry, the
     * server's support address they name, and the records of how the
     * server's own sending went (ProcessHooks.ts says what each is). A
     * worker process without this feature set starts them too (Index.ts).
     */
    NotificationProcessHooks.start();

    /*
     * The server's mail service's bounces, spam complaints and deliveries
     * (#12950): signed by the mail service, so no sign-in. Before /email,
     * whose routes take a cluster key.
     */
    app.use(
      [`/${APP_NAME}${EMAIL_EVENTS_ROUTE}`, EMAIL_EVENTS_ROUTE],
      EmailEventsAPI,
    );
    app.use([`/${APP_NAME}/email`, "/email"], MailAPI);
    app.use([`/${APP_NAME}/sms`, "/sms"], SmsAPI);
    app.use([`/${APP_NAME}/whatsapp`, "/whatsapp"], WhatsAppAPI);
    app.use([`/${APP_NAME}/telegram`, "/telegram"], TelegramAPI);
    app.use([`/${APP_NAME}/webhook`, "/webhook"], WebhookAPI);
    app.use(
      [`/${APP_NAME}/call-and-sms-gateway`, "/call-and-sms-gateway"],
      CallAndSmsGatewayAPI,
    );
    app.use([`/${APP_NAME}/push-relay`, "/push-relay"], PushRelayAPI);
    app.use([`/${APP_NAME}/call`, "/call"], CallAPI);
    app.use([`/${APP_NAME}/smtp-config`, "/smtp-config"], SMTPConfigAPI);
    /*
     * A master admin's test send through the server's own email, SMS and
     * call settings (Admin Dashboard, ServerTestSend). The Admin Dashboard
     * reaches it at NOTIFICATION_URL, as the Dashboard reaches /smtp-config.
     */
    app.use(
      [`/${APP_NAME}${SERVER_TEST_SEND_ROUTE}`, SERVER_TEST_SEND_ROUTE],
      ServerTestSendAPI,
    );
    /*
     * Which AWS identity the server's own Amazon SES signs in as (#7380),
     * for the Admin Dashboard's Amazon SES card: master admins only.
     */
    app.use(
      [`/${APP_NAME}${SERVER_AWS_IDENTITY_ROUTE}`, SERVER_AWS_IDENTITY_ROUTE],
      ServerAwsIdentityAPI,
    );
    app.use([`/${APP_NAME}/phone-number`, "/phone-number"], PhoneNumberAPI);
    app.use([`/${APP_NAME}/incoming-call`, "/incoming-call"], IncomingCallAPI);
    /*
     * Status page subscriber email preview and test send. The Dashboard
     * reaches it at NOTIFICATION_URL (/notification, which the ingress
     * rewrites to /api/notification), like /smtp-config/test.
     */
    app.use(
      [
        `/${APP_NAME}${SubscriberNotificationPreview.routerPath}`,
        SubscriberNotificationPreview.routerPath,
      ],
      SubscriberNotificationPreviewAPI,
    );
    app.use(
      [`/${APP_NAME}/broadcast-email`, "/broadcast-email"],
      BroadcastEmailAPI,
    );
    app.use(["/api/admin/email"], BroadcastEmailAPI);

    /*
     * Every email, SMS, call, WhatsApp and Telegram message and outgoing
     * webhook this process's own workers send is handed to the route above
     * that sends it, without a request: an HTTP request per message only
     * came back into this same code (NotificationRoutesInProcess, #12335).
     * A process that does not serve this API posts to it, as before.
     */
    NotificationRoutesInProcess.serve();
  },
};

export default NotificationFeatureSet;
