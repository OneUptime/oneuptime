import { EVERY_HOUR } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import CloudCostViewSync from "Common/Server/Utils/CloudCost/CloudCostViewSync";

/*
 * ------------------------------------------------------------------
 * Cloud:MakeCloudCostGroups
 *
 * Once an hour, every cost view made per tag value or per owner team gets
 * the groups it is missing: a group for each new value its tag carries in
 * the costs, or for each team that has come to own cloud resources
 * (CloudCostViewSync). A view is given its groups when it is saved too;
 * this tick is for what changes without a save - costs read with a new
 * tag value, owners set by hand or by owner rules. A view per tag value
 * reads its tag again only after its project's costs were read, or after
 * a person changed it; each tag once per project (#12256).
 *
 * No view is started once the run's time limit has passed, and the next
 * run starts with the views this one did not reach (JobRotation).
 * ------------------------------------------------------------------
 */

export const MAKE_CLOUD_COST_GROUPS_JOB_NAME: string =
  "Cloud:MakeCloudCostGroups";

/*
 * A sixth of the hour between runs. It was the 5-minute default, which only
 * marked a longer run failed while it went on (#12154).
 */
export const MAKE_CLOUD_COST_GROUPS_TIME_LIMIT_MS: number = 10 * 60 * 1000;

RunCron(
  MAKE_CLOUD_COST_GROUPS_JOB_NAME,
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: MAKE_CLOUD_COST_GROUPS_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const made: number = await CloudCostViewSync.makeGroupsForAllViews(
        undefined,
        { jobName: MAKE_CLOUD_COST_GROUPS_JOB_NAME, deadline: deadline },
      );

      if (made > 0) {
        logger.debug(
          `${MAKE_CLOUD_COST_GROUPS_JOB_NAME}: made ${made} cost group(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `${MAKE_CLOUD_COST_GROUPS_JOB_NAME}: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
