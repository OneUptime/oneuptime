import MailService from "./Services/MailService";
import { CarriedLogo } from "Common/Server/Utils/Mail/EmailCarriedLogos";
import StatusPageCarriedLogo from "Common/Server/Utils/StatusPage/StatusPageCarriedLogo";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import ProjectSendingStatus from "Common/Server/Utils/ProjectSending/ProjectSendingStatus";
import WorkspaceAppHealthStatus from "Common/Server/Utils/Workspace/WorkspaceAppHealthStatus";
import ServerEmailLogWriter from "Common/Server/Utils/ServerSending/ServerEmailLogWriter";

/*
 * What the Notification service installs in its process besides its routes.
 *
 * Its feature set's init starts these. So does a process that runs the
 * background jobs without that feature set - the worker tier
 * (APP_ROLE=worker, #12135, AppRole.needsNotificationHooks) - because its
 * jobs send in that process: push notifications go out from the job
 * itself (PushNotificationService), and how they went is written down
 * only through ServerSendingStatus's recorder. Each hook replaces the one
 * before, so starting them twice changes nothing.
 */
export default class NotificationProcessHooks {
  public static start(): void {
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
     * How the server's own emails, SMS, calls and push notifications go is
     * written down (ServerSendingStatus), so the server can say whether it
     * can send - to its admins in the product, and on the sign-in pages.
     */
    ServerSendingStatus.startRecordingOutcomes();

    /*
     * And how the SMS, calls and emails sent through a project's own Twilio
     * config or mail server go, on that config, for its owners
     * (ProjectSendingStatus, #12937): the server's status never counts them.
     */
    ProjectSendingStatus.startRecordingOutcomes();

    /*
     * How the Slack and Microsoft Teams apps the server runs with fare -
     * Slack's requests refused for their signature, Microsoft Entra ID
     * refusing the Teams bot's sign-in - for its master admins, in OneUptime
     * Health (WorkspaceAppHealthStatus, #12944).
     */
    WorkspaceAppHealthStatus.startRecordingOutcomes();

    /*
     * The server's own email log (#6878): the emails it sends through its
     * own settings that belong to no project, and the ones it failed to
     * send, for its master admins - never the message itself.
     */
    ServerEmailLogWriter.startWriting();
  }
}
