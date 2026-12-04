import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../../Enterprise/EnterpriseFeature";
import BackupSettingService from "../../Services/BackupSettingService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import BackupSetting from "../../../Models/DatabaseModels/BackupSetting";

/*
 * WHETHER THE ENTERPRISE EDITION BACKS THIS SERVER UP ON ITS SCHEDULE (#12897).
 *
 * On Docker Compose, `npm start` schedules `npm run backup` every night
 * (Scripts/Install/BackupSchedule.js), unless the Enterprise Edition's
 * scheduled backups are on: then the server already backs itself up, and a
 * second backup every night would only fill the disk. `npm start` asks the
 * server through `npm run doctor`'s question (POST /api/admin/health/doctor,
 * the answer's areScheduledBackupsOn).
 *
 * On as ee/Server/Backup/BackupScheduler queues its runs: the Enterprise
 * Edition is loaded, its license includes backups, and a master admin set
 * backups up and left them on.
 */
export default class EnterpriseBackupSchedule {
  @CaptureSpan()
  public static async isOn(): Promise<boolean> {
    if (
      !EnterpriseEdition.isLoaded() ||
      !EnterpriseEdition.isFeatureActive(EnterpriseFeature.Backups)
    ) {
      return false;
    }

    const setting: BackupSetting | null = await BackupSettingService.findOneBy({
      query: {},
      select: { _id: true, isEnabled: true },
      props: { isRoot: true },
    });

    return Boolean(setting?.id) && setting?.isEnabled !== false;
  }
}
