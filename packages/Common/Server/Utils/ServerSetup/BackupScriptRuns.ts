import GlobalConfigService from "../../Services/GlobalConfigService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import {
  BackupScriptCheckIn,
  BackupScriptRun,
  isKeptBackupScriptRunNewer,
  readBackupScriptRun,
  toBackupScriptRun,
} from "../../../Types/Backup/BackupScriptRun";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHAT `npm run backup` TOLD THE SERVER (#7026), KEPT WHERE THE SETUP
 * CHECKLIST READS IT.
 *
 * The route the script calls (POST /api/admin/health/backup-run, behind the
 * cluster key) hands this how the run went; the server keeps it with its
 * own time, the run's end, replacing the run before. The checklist's Backups
 * check reads it (ServerSetupChecklist.readFacts): "Backed up with npm run
 * backup", failing, or out of date a week on.
 *
 * The run before's restore checks are carried on (#12907): most runs check
 * nothing, and when one last restored is what Server Setup says.
 *
 * A Kubernetes install's backups report when each finished (#12904), and
 * may report a backup older than the one the server keeps - the chart's
 * CronJob and a tool of the operator's both reporting, say. The newer run
 * is kept then, and answered.
 */
export default class BackupScriptRuns {
  @CaptureSpan()
  public static async record(data: {
    checkIn: BackupScriptCheckIn;
    now?: Date | undefined;
  }): Promise<BackupScriptRun> {
    const now: Date = data.now || new Date();
    const previous: BackupScriptRun | null =
      await BackupScriptRuns.readPrevious();
    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: data.checkIn,
      now: now,
      previous: previous,
    });

    // A report of an older backup than the one kept: the item stays where it is.
    if (
      previous &&
      isKeptBackupScriptRunNewer({ kept: previous, run: run, now: now })
    ) {
      return previous;
    }

    await GlobalConfigService.writeBackupScriptLastRun(
      run as unknown as JSONObject,
    );

    return run;
  }

  /*
   * The run the server kept before this one, or null. A read that fails
   * never stops the run being recorded: its restore checks start again.
   */
  private static async readPrevious(): Promise<BackupScriptRun | null> {
    try {
      const config: GlobalConfig | null = await GlobalConfigService.findOneById(
        {
          id: ObjectID.getZeroObjectID(),
          select: { backupScriptLastRun: true },
          props: { isRoot: true },
        },
      );

      return readBackupScriptRun(config?.backupScriptLastRun);
    } catch (error) {
      logger.warn(
        "Backups: could not read the last run of npm run backup; its restore checks start again.",
      );
      logger.warn(error);
      return null;
    }
  }
}
