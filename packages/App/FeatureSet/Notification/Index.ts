import BroadcastEmailAPI from "./API/BroadcastEmail";
import CallAPI from "./API/Call";
// API
import MailAPI from "./API/Mail";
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
import MailService from "./Services/MailService";
import NotificationRoutesInProcess from "./Utils/NotificationRoutesInProcess";
import "./Utils/Handlebars";
import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import { CarriedLogo } from "Common/Server/Utils/Mail/EmailCarriedLogos";
import StatusPageCarriedLogo from "Common/Server/Utils/StatusPage/StatusPageCarriedLogo";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import ServerEmailLogWriter from "Common/Server/Utils/ServerSending/ServerEmailLogWriter";
import SubscriberNotificationPreview from "Common/Types/StatusPage/SubscriberNotificationPreview";
import { SERVER_TEST_SEND_ROUTE } from "Common/Types/ServerSetup/ServerTestSend";
import { SERVER_AWS_IDENTITY_ROUTE } from "Common/Types/Email/ServerAwsIdentity";
import "ejs";

const NotificationFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    const APP_NAME: string = "api/notification";
    const app: ExpressApplication = Express.getExpressApp();

    /*
     * A status page's logo goes inside the emails that show it, read from
     * the database (StatusPageCarriedLogo), rather than load from its
     * address when the email is opened.
     */
    MailService.carryStatusPageLogosWith(
      (address: string): Promise<CarriedLogo | null> => {
        return StatusPageCarriedLogo.readAddress(address);
      },
    );

    /*
     * An account email names the server's own support address, where its
     * admins set one (Admin Dashboard > Settings > Help and Support,
     * #10941), read from the copy every page is served from.
     */
    MailService.nameServerSupportAddressWith((): Promise<string | null> => {
      return HelpAndSupportServerSettings.getOwnSupportEmail();
    });

    /*
     * How the server's own emails, SMS and calls go is written down
     * (ServerSendingStatus), so the server can say whether it can send -
     * to its admins in the product, and on the sign-in pages.
     */
    ServerSendingStatus.startRecordingOutcomes();

    /*
     * The server's own email log (#6878): the emails it sends through its
     * own settings that belong to no project, and the ones it failed to
     * send, for its master admins - never the message itself.
     */
    ServerEmailLogWriter.startWriting();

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
