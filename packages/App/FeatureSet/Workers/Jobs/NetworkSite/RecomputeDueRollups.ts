import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import NetworkSiteService, {
  SiteRollupRun,
} from "Common/Server/Services/NetworkSiteService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import { NETWORK_SITE_ROLLUP_JOB } from "Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * A project's network site rollup job (NetworkSiteRollupQueue, #12355).
 * Monitor status changes mark the sites of the devices they stamp due, as
 * does every other change to what a site rolls up and the stale-rollup
 * sweep (#12526), and this rolls up those sites and each site above them,
 * once for the whole burst (NetworkSiteService.recomputeDueRollups). One
 * runs at a time per project, and one waits; nothing else rolls up the
 * project's sites while Valkey is up.
 *
 * It stops between sites once its time limit runs out (JobDeadline): the
 * sites left are due again, and the project's next job rolls them up.
 *
 * A run that fails is tried again by BullMQ, after a backoff, and finds the
 * sites it took still taken. Should its last attempt fail too, they wait
 * for the project's next change, whose job takes them with its own, or for
 * the five-minute stale-rollup sweep.
 */
export async function recomputeDueNetworkSiteRollups(
  job?: QueueJob,
  deadline: JobDeadline = JobDeadline.none(),
): Promise<void> {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const projectIdText: unknown = data["projectId"];

  if (typeof projectIdText !== "string" || !projectIdText) {
    logger.warn(
      `${NETWORK_SITE_ROLLUP_JOB}: a job that does not say which project it is for was dropped.`,
    );
    return;
  }

  const run: SiteRollupRun = await NetworkSiteService.recomputeDueRollups({
    projectId: new ObjectID(projectIdText),
    deadline: deadline,
  });

  logger.debug(
    `${NETWORK_SITE_ROLLUP_JOB}: rolled up ${run.rolledUp} network site(s) of project ${projectIdText}${
      run.notReached.length > 0
        ? `; ${run.notReached.length} left for the next run, out of time`
        : ""
    }.`,
  );
}

JobDictionary.setJobFunction(
  NETWORK_SITE_ROLLUP_JOB,
  recomputeDueNetworkSiteRollups,
);
