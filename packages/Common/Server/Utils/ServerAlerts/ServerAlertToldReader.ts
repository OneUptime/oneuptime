import GlobalConfigService from "../../Services/GlobalConfigService";
import { SERVER_CHANNEL_SETUP_SELECT } from "../ServerSending/ServerChannelSetup";
import ServerSendingStatus from "../ServerSending/ServerSendingStatus";
import CaptureSpan from "../Telemetry/CaptureSpan";
import ServerAlertReachReader, {
  SERVER_ALERT_SETTINGS_SELECT,
} from "./ServerAlertReachReader";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import ServerAlertsAnswerUtil, {
  ServerAlertToldRow,
} from "../../../Types/ServerSending/ServerAlertsAnswer";

/*
 * WHAT EACH OUTAGE NOTIFICATION LAST TOLD, READ FROM THE SERVER (#12788).
 *
 * What the job keeps of what it told (GlobalConfig.serverAlertState), what
 * master admins chose and where the server's channels stand, so the
 * Outage Notifications card lists every subject: what it tells, when it
 * last did, and where a message about it goes now
 * (ServerAlertsAnswerUtil.getTold).
 */
export default class ServerAlertToldReader {
  // Throws when the settings row cannot be read.
  @CaptureSpan()
  public static async read(): Promise<Array<ServerAlertToldRow>> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        ...SERVER_ALERT_SETTINGS_SELECT,
        ...SERVER_CHANNEL_SETUP_SELECT,
        serverSendingHealth: true,
        serverAlertState: true,
      },
      props: { isRoot: true },
    });

    return ServerAlertsAnswerUtil.getTold({
      serverAlertState: config?.serverAlertState,
      answer: {
        channels: ServerSendingStatus.getStatusesFrom(config),
        globalProbes: null,
      },
      settings: ServerAlertReachReader.getSettings(config),
    });
  }
}
