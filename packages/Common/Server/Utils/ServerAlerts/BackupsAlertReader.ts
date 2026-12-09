import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import EnterpriseBackupSchedule from "../Backup/EnterpriseBackupSchedule";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import ServerSetupChecklist from "../ServerSetup/ServerSetupChecklist";
import Select from "../../Types/Database/Select";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { readBackupScriptRun } from "../../../Types/Backup/BackupScriptRun";
import BackupAlerts, {
  ServerAlertBackupsSignal,
} from "../../../Types/ServerSending/BackupAlerts";
import { ServerSetupBackupSchedule } from "../../../Types/ServerSetup/ServerSetupBackupSchedule";
import ServerSetupChecklistUtil, {
  ServerSetupCheckResult,
  ServerSetupFacts,
} from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * WHERE THE SERVER'S BACKUPS STAND, FOR OUTAGE NOTIFICATIONS (#12788).
 *
 * Read as the server setup checklist's Backups step reads them - the last
 * run `npm run backup` told the server of (GlobalConfig.backupScriptLastRun),
 * the Enterprise Edition's last scheduled backup (BackupRun) and the
 * schedule it is judged by (BackupSetting, #13089), and an admin's word
 * that the server is backed up - so the step, OneUptime Health's finding
 * and the notification never disagree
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
   * BACKUPS_ALERT_SELECT). Throws when the last backup, or the schedule it
   * is judged by, cannot be read: backups that could not be judged are
   * never said to have failed, stopped or worked.
   */
  @CaptureSpan()
  public static async readCheck(data: {
    config: GlobalConfig | null;
    now: Date;
  }): Promise<ServerSetupCheckResult> {
    const lastBackup: ServerSetupFacts["lastBackup"] =
      await ServerSetupChecklist.readLastBackup();
    // Null without the Enterprise Edition, or with backups not set up (#13089).
    const backupSchedule: ServerSetupBackupSchedule | null =
      await EnterpriseBackupSchedule.read();

    return ServerSetupChecklistUtil.getBackupsCheck(
      {
        lastBackup: lastBackup,
        lastScriptBackup: readBackupScriptRun(data.config?.backupScriptLastRun),
        hasScheduledBackups: EnterpriseEdition.isLoaded(),
        backupSchedule: backupSchedule,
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
