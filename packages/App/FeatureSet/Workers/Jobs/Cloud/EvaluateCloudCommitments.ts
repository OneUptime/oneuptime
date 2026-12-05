import { EVERY_HOUR } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import CloudCommitmentAlertEvaluator from "Common/Server/Utils/CloudConnection/CloudCommitmentAlertEvaluator";

/*
 * ------------------------------------------------------------------
 * Cloud:EvaluateCloudCommitments
 *
 * Once an hour, every project's commitments (CloudCommitment) and each of
 * its accounts' coverage are checked against its commitment alerts - before
 * a commitment ends (90, 30 and 7 days by default), while one is under-used,
 * when coverage falls - and the alerts that no longer hold are resolved
 * (CloudCommitmentAlertEvaluator). A connection checks its project's right
 * after it reads its commitments too, once a day; this tick is for what
 * comes without a read: the days running out.
 *
 * No project is started once the run's time limit has passed, and the next
 * run starts with the projects this one did not reach (JobRotation).
 * ------------------------------------------------------------------
 */

export const EVALUATE_CLOUD_COMMITMENTS_JOB_NAME: string =
  "Cloud:EvaluateCloudCommitments";

/*
 * A sixth of the hour between runs. It was the 5-minute default, which only
 * marked a longer run failed while it went on (#12154).
 */
export const EVALUATE_CLOUD_COMMITMENTS_TIME_LIMIT_MS: number = 10 * 60 * 1000;

RunCron(
  EVALUATE_CLOUD_COMMITMENTS_JOB_NAME,
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: EVALUATE_CLOUD_COMMITMENTS_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const evaluated: number = await CloudCommitmentAlertEvaluator.evaluateAll(
        {
          jobName: EVALUATE_CLOUD_COMMITMENTS_JOB_NAME,
          deadline: deadline,
        },
      );

      if (evaluated > 0) {
        logger.debug(
          `${EVALUATE_CLOUD_COMMITMENTS_JOB_NAME}: checked the commitments of ${evaluated} project(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `${EVALUATE_CLOUD_COMMITMENTS_JOB_NAME}: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
