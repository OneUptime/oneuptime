import { EVERY_HOUR } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import CloudBudgetEvaluator from "Common/Server/Utils/CloudConnection/CloudBudgetEvaluator";

/*
 * ------------------------------------------------------------------
 * Cloud:EvaluateCloudBudgets
 *
 * Once an hour, every enabled cloud budget (CloudBudget) is compared with
 * what its accounts cost this month so far and are on course to cost, and
 * raises its alerts (CloudBudgetEvaluator). A connection checks its
 * project's budgets right after it reads their costs too; this tick is for
 * what comes without a read: a new month (the spend starts from nothing,
 * last month's alerts are resolved) and a budget saved while its
 * accounts' costs were not being read. So a budget checked from its costs
 * earlier the same UTC day is left as that check left it while nothing it
 * is checked against has changed since: no read of its project's costs,
 * no change to it or to its project's basis (#12271).
 *
 * No budget is started once the run's time limit has passed, and the next
 * run starts with the budgets this one did not reach (JobRotation).
 * ------------------------------------------------------------------
 */

export const EVALUATE_CLOUD_BUDGETS_JOB_NAME: string =
  "Cloud:EvaluateCloudBudgets";

/*
 * A sixth of the hour between runs. It was the 5-minute default, which only
 * marked a longer run failed while it went on (#12154).
 */
export const EVALUATE_CLOUD_BUDGETS_TIME_LIMIT_MS: number = 10 * 60 * 1000;

RunCron(
  EVALUATE_CLOUD_BUDGETS_JOB_NAME,
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: EVALUATE_CLOUD_BUDGETS_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const evaluated: number = await CloudBudgetEvaluator.evaluateAll({
        jobName: EVALUATE_CLOUD_BUDGETS_JOB_NAME,
        deadline: deadline,
      });

      if (evaluated > 0) {
        logger.debug(
          `${EVALUATE_CLOUD_BUDGETS_JOB_NAME}: checked ${evaluated} cloud budget(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `${EVALUATE_CLOUD_BUDGETS_JOB_NAME}: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
