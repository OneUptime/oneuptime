import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../../Enterprise/EnterpriseFeature";
import BackupSettingService from "../../Services/BackupSettingService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import BackupSetting from "../../../Models/DatabaseModels/BackupSetting";
import {
  DEFAULT_BACKUP_FREQUENCY,
  getNextScheduledBackupAt,
  isBackupFrequency,
} from "../../../Types/Backup/BackupSchedule";
import { ServerSetupBackupSchedule } from "../../../Types/ServerSetup/ServerSetupBackupSchedule";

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

  /*
   * The schedule as the setup checklist judges the last backup by it
   * (#12900): on or off, how often, when it runs next (a retry of a backup
   * a restart cut short included) and whether the license lets it. Null
   * where the Enterprise Edition is not loaded, or backups are not set up.
   */
  @CaptureSpan()
  public static async read(): Promise<ServerSetupBackupSchedule | null> {
    if (!EnterpriseEdition.isLoaded()) {
      return null;
    }

    const setting: BackupSetting | null = await BackupSettingService.findOneBy({
      query: {},
      select: {
        _id: true,
        isEnabled: true,
        frequency: true,
        nextBackupAt: true,
        retryBackupAt: true,
      },
      props: { isRoot: true },
    });

    if (!setting?.id) {
      return null;
    }

    const nextBackupAt: Date | null = getNextScheduledBackupAt(setting);

    return {
      isEnabled: setting.isEnabled !== false,
      frequency: isBackupFrequency(setting.frequency)
        ? setting.frequency
        : DEFAULT_BACKUP_FREQUENCY,
      nextBackupAt: nextBackupAt ? nextBackupAt.toISOString() : null,
      isLicensed: EnterpriseEdition.isFeatureActive(EnterpriseFeature.Backups),
    };
  }
}
