import { IsBillingEnabled } from "../../EnvironmentConfig";
import ProjectCallSMSConfigService, {
  ProjectDefaultTwilioConfigHealth,
} from "../../Services/ProjectCallSMSConfigService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import ServerSendingStatus from "./ServerSendingStatus";
import ObjectID from "../../../Types/ObjectID";
import { ProjectCanSendAnswer } from "../../../Types/ServerSending/ProjectCanSend";
import ProjectSendingHealthUtil from "../../../Types/ProjectSending/ProjectSendingHealth";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

/*
 * WHETHER A PAGE CAN REACH A PROJECT'S PEOPLE BY EMAIL, SMS AND CALL
 * (Types/ServerSending/ProjectCanSend, #7151, #6880).
 *
 * As the senders pick what a message goes out through (#12937): an SMS or
 * a call through the project's default Twilio config for that kind of
 * message first - and only when the project has none, through the
 * server's own account or gateway (TwilioAccountAvailability). Email goes
 * out through the server's own settings.
 *
 * So the project's default config answers for its kind, on OneUptime
 * Cloud too: no while its sends fail (Types/ProjectSending/
 * ProjectSendingHealth) - Twilio refused its credentials, its account,
 * its numbers - whatever the server's own channels can do, as the senders
 * never fall back to them. The server's channels answer for the rest,
 * read from its sending status (ServerSendingStatus): not set up, or
 * failing, is no. OneUptime Cloud's own channels answer yes: its sending
 * is its operator's to watch.
 *
 * A yes or no per channel, and nothing else: what is missing, what a
 * provider said and every setting stay the server's admins'
 * (GET /global-config/sending-status) and the project's owners' and
 * admins' (the config's Sending Health).
 */
export default class ProjectCanSendReader {
  @CaptureSpan()
  public static async read(projectId: ObjectID): Promise<ProjectCanSendAnswer> {
    const [smsConfig, callConfig] = await Promise.all([
      ProjectCallSMSConfigService.getProjectDefaultTwilioConfigHealth(
        projectId,
        TwilioMessageKind.SMS,
      ),
      ProjectCallSMSConfigService.getProjectDefaultTwilioConfigHealth(
        projectId,
        TwilioMessageKind.Call,
      ),
    ]);

    const serverCanSend: (channel: ServerSendingChannel) => boolean =
      await ProjectCanSendReader.readServerChannels();

    return {
      email: serverCanSend(ServerSendingChannel.Email),
      sms: ProjectCanSendReader.canSendThroughTwilio({
        projectConfig: smsConfig,
        kind: TwilioMessageKind.SMS,
        serverCanSend: serverCanSend(ServerSendingChannel.SMS),
      }),
      call: ProjectCanSendReader.canSendThroughTwilio({
        projectConfig: callConfig,
        kind: TwilioMessageKind.Call,
        serverCanSend: serverCanSend(ServerSendingChannel.Call),
      }),
    };
  }

  /*
   * Whether the server's own channels can send: yes on OneUptime Cloud,
   * whose sending is its operator's to watch; else from its sending
   * status, where a status not read is not known not to send.
   */
  private static async readServerChannels(): Promise<
    (channel: ServerSendingChannel) => boolean
  > {
    if (IsBillingEnabled) {
      return (): boolean => {
        return true;
      };
    }

    const statuses: Array<ServerChannelStatus> =
      await ServerSendingStatus.getStatuses();

    return (channel: ServerSendingChannel): boolean => {
      const status: ServerChannelStatus | undefined = statuses.find(
        (candidate: ServerChannelStatus): boolean => {
          return candidate.channel === channel;
        },
      );

      return !status || ServerSendingStatusUtil.canSendNow(status);
    };
  }

  /*
   * An SMS or a call goes out through the project's own default Twilio
   * config for its kind, while its sends through it do not fail; or, when
   * the project has none, through the server's own account or gateway.
   */
  private static canSendThroughTwilio(data: {
    projectConfig: ProjectDefaultTwilioConfigHealth | null;
    kind: TwilioMessageKind;
    serverCanSend: boolean;
  }): boolean {
    if (!data.projectConfig) {
      return data.serverCanSend;
    }

    return (
      ProjectSendingHealthUtil.getTwilioStatus(
        data.projectConfig.health,
        data.kind,
      ).state !== ServerSendingState.Failing
    );
  }
}
