import { IsBillingEnabled } from "../../EnvironmentConfig";
import GlobalConfigService from "../../Services/GlobalConfigService";
import Select from "../../Types/Database/Select";
import { SERVER_CHANNEL_SETUP_SELECT } from "../ServerSending/ServerChannelSetup";
import ServerSendingStatus from "../ServerSending/ServerSendingStatus";
import CaptureSpan from "../Telemetry/CaptureSpan";
import MasterAdminRecipients, {
  MasterAdminDevices,
  MasterAdminRecipient,
} from "./MasterAdminRecipients";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import ServerAlertReachUtil, {
  ServerAlertReach,
} from "../../../Types/ServerSending/ServerAlertReach";
import {
  getServerAlertSettings,
  ServerAlertSettings,
} from "../../../Types/ServerSending/ServerAlerts";
import { ServerChannelStatus } from "../../../Types/ServerSending/ServerSendingStatus";
import ServerAlertDestinationsUtil from "../../../Types/ServerSending/ServerAlertDestinations";

/*
 * WHOM OUTAGE NOTIFICATIONS REACH NOW, READ FROM THE SERVER (#12787).
 *
 * What master admins chose (Settings > Emails > Outage Notifications),
 * where the server's own channels stand (ServerSendingStatus), and how
 * many devices push reaches (MasterAdminRecipients), worked out by
 * Types/ServerSending/ServerAlertReach. Read by the Outage Notifications
 * card (GET /global-config/server-alerts), the server setup checklist's
 * Outage notifications step - and through it OneUptime Health - and the
 * job, which says in the server log when nobody would be told.
 */

// What the settings row must hold for getSettings.
export const SERVER_ALERT_SETTINGS_SELECT: Select<GlobalConfig> = {
  serverAlertPhoneNumber: true,
  isServerAlertPushOn: true,
  adminNotificationEmail: true,
  // The alert destinations (#12789): how many, and which are on this server.
  serverAlertDestinations: true,
};

export default class ServerAlertReachReader {
  // Where the notifications go, from the settings row, as the job reads it.
  public static getSettings(config: GlobalConfig | null): ServerAlertSettings {
    return getServerAlertSettings({
      smsNumber: config?.serverAlertPhoneNumber?.toString() || null,
      isPushOn: config?.isServerAlertPushOn ?? null,
      adminNotificationEmail:
        config?.adminNotificationEmail?.toString() || null,
      isBillingEnabled: IsBillingEnabled,
      destinations: ServerAlertDestinationsUtil.getReachOf(
        ServerAlertDestinationsUtil.read(config?.serverAlertDestinations),
      ),
    });
  }

  /*
   * Whom they reach now. `config` is the settings row, read when left out;
   * `channels`, where the server's channels stand, read from it when left
   * out. Throws when what it needs cannot be read: a reach it could not
   * work out is never said to be anyone, or no one.
   */
  @CaptureSpan()
  public static async read(data?: {
    config?: GlobalConfig | null | undefined;
    channels?: Array<ServerChannelStatus> | undefined;
  }): Promise<ServerAlertReach> {
    const config: GlobalConfig | null =
      data?.config !== undefined
        ? data.config
        : await GlobalConfigService.findOneById({
            id: ObjectID.getZeroObjectID(),
            select: {
              ...SERVER_ALERT_SETTINGS_SELECT,
              ...SERVER_CHANNEL_SETUP_SELECT,
              serverSendingHealth: true,
            },
            props: { isRoot: true },
          });
    const channels: Array<ServerChannelStatus> =
      data?.channels || ServerSendingStatus.getStatusesFrom(config);
    const masterAdmins: Array<MasterAdminRecipient> =
      await MasterAdminRecipients.readMasterAdmins();
    const devices: MasterAdminDevices =
      await MasterAdminRecipients.readDevices(masterAdmins);

    return ServerAlertReachUtil.getReach({
      settings: ServerAlertReachReader.getSettings(config),
      answer: { channels: channels, globalProbes: null },
      masterAdmins: masterAdmins.length,
      masterAdminsWithDevices: devices.masterAdminsWithDevices,
      devices: devices.devices,
    });
  }
}
