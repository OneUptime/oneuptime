import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../../Enterprise/EnterpriseFeature";
import BackupRunService from "../../Services/BackupRunService";
import BackupSettingService from "../../Services/BackupSettingService";
import QueryHelper from "../../Types/Database/QueryHelper";
import CaptureSpan from "../Telemetry/CaptureSpan";
import BackupRun from "../../../Models/DatabaseModels/BackupRun";
import BackupSetting from "../../../Models/DatabaseModels/BackupSetting";
import {
  BackupRestoreChecks,
  readBackupDrillCouldNotRun,
  readBackupDrillRestoreSeconds,
} from "../../../Types/Backup/BackupRestoreChecks";
import {
  BackupRunKind,
  BackupRunStatus,
} from "../../../Types/Backup/BackupRunTypes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";

/*
 * WHAT THE ENTERPRISE EDITION'S RESTORE DRILLS PROVED (#12907), AS THE
 * SETUP CHECKLIST READS IT.
 *
 * A drill restores the newest backup into scratch databases beside the live
 * ones, checks it and drops them (ee/Server/Backup/RestoreDrill), weekly
 * once a master admin turns drills on. Its run is a BackupRun of kind
 * drill. The checklist's Backups item says when one last passed and how
 * long its restores took, a drill since that failed - or could not run, as
 * when OneUptime restarted while it ran, which proves nothing either way -
 * and, with drills on, that none passed in 30 days
 * (Types/Backup/BackupRestoreChecks).
 */
export default class EnterpriseRestoreDrills {
  /*
   * The drills, or null where the Enterprise Edition is not loaded, backups
   * are not set up, or no drill ever ran and none is scheduled. Scheduled
   * while drills and backups are on and the license includes backups: the
   * scheduler queues none otherwise.
   */
  @CaptureSpan()
  public static async read(): Promise<BackupRestoreChecks | null> {
    if (!EnterpriseEdition.isLoaded()) {
      return null;
    }

    const setting: BackupSetting | null = await BackupSettingService.findOneBy({
      query: {},
      select: { _id: true, isEnabled: true, isDrillEnabled: true },
      props: { isRoot: true },
    });

    if (!setting?.id) {
      return null;
    }

    const finished: ReturnType<typeof QueryHelper.any> = QueryHelper.any([
      BackupRunStatus.Succeeded,
      BackupRunStatus.Failed,
    ]);

    const [passed, newest, first] = await Promise.all([
      BackupRunService.findOneBy({
        query: { kind: BackupRunKind.Drill, status: BackupRunStatus.Succeeded },
        select: { finishedAt: true, runnerState: true },
        sort: { finishedAt: SortOrder.Descending },
        props: { isRoot: true },
      }),
      BackupRunService.findOneBy({
        query: { kind: BackupRunKind.Drill, status: finished },
        select: { status: true, finishedAt: true, runnerState: true },
        sort: { finishedAt: SortOrder.Descending },
        props: { isRoot: true },
      }),
      BackupRunService.findOneBy({
        query: { kind: BackupRunKind.Drill, status: finished },
        select: { finishedAt: true },
        sort: { finishedAt: SortOrder.Ascending },
        props: { isRoot: true },
      }),
    ]);

    const isScheduled: boolean =
      setting.isDrillEnabled === true &&
      setting.isEnabled !== false &&
      EnterpriseEdition.isFeatureActive(EnterpriseFeature.Backups);

    if (!newest && !isScheduled) {
      return null;
    }

    const isoOf: (run: BackupRun | null) => string | null = (
      run: BackupRun | null,
    ): string | null => {
      return run?.finishedAt ? new Date(run.finishedAt).toISOString() : null;
    };

    const passedAt: string | null = isoOf(passed);
    const newestAt: string | null = isoOf(newest);
    const isNewestFailed: boolean =
      newest?.status === BackupRunStatus.Failed &&
      newestAt !== null &&
      (passedAt === null ||
        new Date(newestAt).getTime() > new Date(passedAt).getTime());

    return {
      isScheduled: isScheduled,
      firstAt: isoOf(first),
      passed: passedAt
        ? {
            at: passedAt,
            restoreSeconds: readBackupDrillRestoreSeconds(passed?.runnerState),
          }
        : null,
      notPassed:
        isNewestFailed && newestAt
          ? {
              at: newestAt,
              couldNotRun: readBackupDrillCouldNotRun(newest?.runnerState),
            }
          : null,
    };
  }
}
