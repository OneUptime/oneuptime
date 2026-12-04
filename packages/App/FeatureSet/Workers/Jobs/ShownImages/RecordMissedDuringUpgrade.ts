import RunCron from "../../Utils/Cron";
import { EVERY_FIFTEEN_MINUTE, EVERY_MINUTE } from "Common/Utils/CronTime";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import DataMigrationService from "Common/Server/Services/DataMigrationService";
import ShownImagesMissedDuringUpgrade, {
  RECORD_MISSED_JOB_NAME,
} from "Common/Server/Utils/File/ShownImagesMissedDuringUpgrade";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";

/*
 * Records the images shown by the records that a server of the release
 * before saved while the upgrade rolled out (#11554): a day after a server
 * of this release first ran this - once no server of the release before
 * can still be saving - every record saved since ShownImage was first
 * recorded is read again, a table at a time, and the images of its own
 * project it shows are recorded, so their addresses open them for the
 * people who may read it. Until then, such a record shows a newly pasted
 * image to its uploader alone. Once every table is read, a run does nothing
 * (ShownImagesMissedDuringUpgrade).
 *
 * Every 15 minutes, and at startup: one run at a time (CronLock), each
 * bounded by its time limit - a table's read stops within it, and the
 * tables left wait for the next run.
 */
export const RECORD_MISSED_TIME_LIMIT_IN_MS: number = 45 * 60 * 1000;

RunCron(
  RECORD_MISSED_JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_MINUTE : EVERY_FIFTEEN_MINUTE,
    runOnStartup: true,
    timeoutInMS: RECORD_MISSED_TIME_LIMIT_IN_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      await ShownImagesMissedDuringUpgrade.run({
        runner: DataMigrationService.getRepository().manager,
        now: OneUptimeDate.getCurrentDate(),
        deadline: deadline,
      });
    } catch (err) {
      logger.error(
        `${RECORD_MISSED_JOB_NAME}: recording the images shown by records saved while the upgrade rolled out failed; the next run tries again, and their uploaders keep seeing them meanwhile: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
