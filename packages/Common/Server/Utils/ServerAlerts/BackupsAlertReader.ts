import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import ServerSetupChecklist from "../ServerSetup/ServerSetupChecklist";
import Select from "../../Types/Database/Select";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { readBackupScriptRun } from "../../../Types/Backup/BackupScriptRun";
import BackupAlerts, {
  ServerAlertBackupsSignal,
} from "../../../Types/ServerSending/BackupAlerts";
import ServerSetupChecklistUtil, {
  ServerSetupCheckResult,
} from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * WHERE THE SERVER'S BACKUPS STAND, FOR OUTAGE NOTIFICATIONS (#12788).
 *
 * Read as the server setup checklist's Backups step reads them - the last
 * run `npm run backup` told the server of (GlobalConfig.backupScriptLastRun),
 * the Enterprise Edition's last scheduled backup (BackupRun), and an
 * admin's word that the server is backed up - so the step, OneUptime
 * Health's finding and the notification never disagree
 * (ServerSetupChecklistUtil.getBackupsCheck). What is told of it is
 * BackupAlerts' to say.
 */

// What the settings row must hold for read.
export const BACKUPS_ALERT_SELECT: Select<GlobalConfig> = {
  backupScriptLastRun: true,
  serverSetupChoices: true,
};

export default class BackupsAlertReader {
  /*
   * The Backups step at `now`, from the settings row (read with
   * BACKUPS_ALERT_SELECT). Throws when the last backup cannot be read: one
   * that could not be read is never said to have failed, or to work.
   */
  @CaptureSpan()
  public static async readCheck(data: {
    config: GlobalConfig | null;
    now: Date;
  }): Promise<ServerSetupCheckResult> {
    return ServerSetupChecklistUtil.getBackupsCheck(
      {
        lastBackup: await ServerSetupChecklist.readLastBackup(),
        lastScriptBackup: readBackupScriptRun(data.config?.backupScriptLastRun),
        hasScheduledBackups: EnterpriseEdition.isLoaded(),
        installKind: getServerInstallKind(process.env),
        choices: ServerSetupChecklistUtil.readChoices(
          data.config?.serverSetupChoices,
        ),
      },
      data.now,
    );
  }

  // What outage notifications say of the backups; null: nothing to say.
  public static async read(data: {
    config: GlobalConfig | null;
    now: Date;
  }): Promise<ServerAlertBackupsSignal | null> {
    return BackupAlerts.evaluate(await BackupsAlertReader.readCheck(data));
  }
}
