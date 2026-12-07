import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import CloudResourceService from "Common/Server/Services/CloudResourceService";
import CloudResourceInstanceService, {
  CloudResourceStaleCutoff,
} from "Common/Server/Services/CloudResourceInstanceService";
import CloudAppService from "Common/Server/Services/CloudAppService";
import CloudAppRevisionService from "Common/Server/Services/CloudAppRevisionService";
import OneUptimeDate from "Common/Types/Date";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { CloudResourceKind } from "Common/Types/Cloud/CloudResourceKind";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * Cloud:CleanupStaleResources
 *
 * Runs every 5 minutes. Two steps:
 *   1. Flip cloud environments to "disconnected" when telemetry has
 *      stopped arriving. CloudResourceService.markDisconnectedResources
 *      was written but never scheduled — verified: this cron is its
 *      only scheduled caller in the repo — so until now every cloud
 *      environment's status pill read "Connected" forever, including
 *      environments whose collector had been torn down months earlier.
 *      The 15-minute threshold and the reason it must stay well above
 *      the 5-minute OTel ingest maintenance fence both live in that
 *      service, so this cron carries no duplicate policy. Every other
 *      pillar has the identical sweeper (Docker / IoT / Proxmox / Ceph /
 *      DockerSwarm / Host / RUM).
 *   2. For each CONNECTED environment, hard-delete CloudResourceInstance
 *      rows (running tasks) whose lastSeenAt is older than the stale
 *      threshold. Tasks churn on every deploy and scale event and
 *      nothing ever reports a task as gone — it just stops sending — so
 *      without this the Instances tab and the overview's "running
 *      tasks" count every task that ever existed. One statement prunes a
 *      whole page of up to 10,000 environments, each against its own
 *      cutoff (#12362). Threshold and delete
 *      both live in CloudResourceInstanceService (getStaleThresholdDate /
 *      deleteStaleForResources — default 15 minutes = 3x the ingest
 *      fence; override with CLOUD_INSTANCE_STALE_MINUTES, minimum 10) so
 *      this cron carries no duplicate policy. The cutoff is anchored to
 *      each environment's own lastSeenAt rather than wall-clock now:
 *      instance rows and the environment row are refreshed on the same
 *      fence-gated ingest path, so at collector death both go stale
 *      together, and with the disconnect and prune thresholds both at
 *      15 minutes a wall-clock cutoff could wipe the last-known task
 *      list of a still-"connected" environment on the tick just before
 *      step 1 would have flipped it. Anchoring freezes the prune clock
 *      at the last telemetry the environment actually sent.
 *
 * Skipping disconnected environments is deliberate: during a transient
 * collector outage we want to preserve the last-known inventory rather
 * than wipe the overview page. When telemetry resumes, the next batch
 * refreshes lastSeenAt on the environment and on every task that is
 * still alive, and only the tasks that really died age out on the
 * following tick.
 *
 * Cloud RESOURCES (the IaaS and PaaS resources discovered from Azure
 * Monitor, CloudWatch and Cloud Monitoring - CloudResourceKind.Resource)
 * have no instances. They get two steps of their own:
 *   3. "Not reporting" after CLOUD_RESOURCE_DISCONNECTED_MINUTES (60)
 *      without a datapoint - longer than an environment's 15, because a
 *      collector polls the provider's monitoring API every one to five
 *      minutes and a quiet resource can skip polls. One set-based
 *      UPDATE (markUnreportedMonitoredResources).
 *   4. Archived after CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS (default 7) without
 *      a datapoint - nothing ever reports a resource as deleted, it just
 *      stops reporting - and restored as soon as it reports again
 *      (archiveUnseenMonitoredResources / restoreReportingMonitoredResources;
 *      the rules for a person's own archive and restore live there).
 *
 * App Platforms' apps (CloudApp) and their revisions (CloudAppRevision) get
 * a fifth step, once an hour (the first tick of each hour):
 *   5. An app that sent nothing for CLOUD_APP_RETENTION_DAYS (30) is
 *      removed with its revisions - a service deleted on its platform just
 *      stops sending - and a revision no instance reported for as long is
 *      removed, except the one its app runs now. Anchored to the
 *      environment's own lastSeenAt, as the instance prune is: an
 *      environment whose telemetry stopped altogether keeps its apps and
 *      their history until it reports again.
 *   6. Every app of a platform its provider's monitoring measures (an App
 *      Service site or slot, a Container App, a Cloud Run, App Engine, App
 *      Runner or ECS service) is tied again to the Cloud Resource it runs
 *      as (#10407, #6793, #6794, CloudAppService.linkPlatformResources):
 *      the sweep in step 4 archives a resource that went silent and
 *      restores one that reports again, a collector discovers resources no
 *      connection reads, and a person deletes one - each changes which
 *      resource an app keeps. A connection's read links its project's apps
 *      as it ends; this catches the rest, and ties the apps that were there
 *      before the link was kept.
 * ------------------------------------------------------------------
 */

const JOB_NAME: string = "Cloud:CleanupStaleResources";

/*
 * Whether this tick prunes apps and revisions: the first tick of each hour.
 * Exported for tests.
 */
export function isAppPruneTick(now: Date): boolean {
  return now.getUTCMinutes() < 5;
}

/*
 * Step 5: every environment's apps and revisions that have sent nothing for
 * the retention days before the environment's own last telemetry.
 */
async function pruneUnseenAppsAndRevisions(
  deadline: JobDeadline = JobDeadline.none(),
): Promise<void> {
  let apps: number = 0;
  let revisions: number = 0;
  let afterId: string | null = null;

  while (!deadline.hasPassed()) {
    const environments: Array<CloudResource> =
      await CloudResourceService.findBy({
        query: {
          cloudResourceKind: CloudResourceKind.Environment,
          ...(afterId
            ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
            : {}),
        },
        select: { _id: true, lastSeenAt: true },
        sort: { _id: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    if (environments.length === 0) {
      break;
    }

    for (const environment of environments) {
      if (deadline.hasPassed()) {
        break;
      }

      if (!environment._id || !environment.lastSeenAt) {
        continue;
      }

      const cloudResourceId: ObjectID = new ObjectID(
        environment._id.toString(),
      );
      const cutoff: Date = CloudAppService.getUnseenThresholdDate(
        OneUptimeDate.fromString(environment.lastSeenAt),
      );

      try {
        apps += await CloudAppService.deleteUnseenForResource({
          cloudResourceId,
          olderThan: cutoff,
        });
        revisions += await CloudAppRevisionService.deleteUnseenForResource({
          cloudResourceId,
          olderThan: cutoff,
        });
      } catch (err) {
        logger.error(
          `${JOB_NAME}: app prune failed for cloud environment ${environment._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    const lastId: string | undefined =
      environments[environments.length - 1]?._id?.toString();

    if (environments.length < LIMIT_MAX || !lastId) {
      break;
    }

    afterId = lastId;
  }

  if (apps > 0 || revisions > 0) {
    logger.debug(
      `${JOB_NAME}: removed ${apps} app(s) and ${revisions} revision(s) that sent nothing for ${CloudAppService.getRetentionDays()} days`,
    );
  }
}

/*
 * Step 6: every project's apps, tied again to the cloud resources they run
 * as. One project failing is logged by the link itself, and the others go
 * on.
 */
async function linkAppsToTheirCloudResources(
  deadline: JobDeadline = JobDeadline.none(),
): Promise<void> {
  const projectIds: Array<ObjectID> =
    await CloudAppService.findProjectIdsWithPlatformResourceApps();
  let changed: number = 0;

  for (const projectId of projectIds) {
    if (deadline.hasPassed()) {
      break;
    }

    changed += await CloudAppService.linkPlatformResourcesSafely({
      projectId,
    });
  }

  if (changed > 0) {
    logger.debug(
      `${JOB_NAME}: tied ${changed} app(s) to another cloud resource, or to none`,
    );
  }
}

RunCron(
  JOB_NAME,
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    // A step that fails ends the run as failed once every step ran (#12930).
    try {
      try {
        await CloudResourceService.markDisconnectedResources();
      } catch (err) {
        logger.error(
          `${JOB_NAME}: markDisconnectedResources failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      try {
        await CloudResourceService.markUnreportedMonitoredResources();
      } catch (err) {
        logger.error(
          `${JOB_NAME}: markUnreportedMonitoredResources failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      try {
        const restored: number =
          await CloudResourceService.restoreReportingMonitoredResources();
        const archived: number =
          await CloudResourceService.archiveUnseenMonitoredResources();
        if (restored > 0 || archived > 0) {
          logger.debug(
            `${JOB_NAME}: restored ${restored} and archived ${archived} cloud resource(s)`,
          );
        }
      } catch (err) {
        logger.error(
          `${JOB_NAME}: cloud resource auto-archive failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      // Steps 5 and 6, once an hour, each in its own try block like the others.
      if (isAppPruneTick(OneUptimeDate.getCurrentDate())) {
        try {
          await pruneUnseenAppsAndRevisions(deadline);
        } catch (err) {
          logger.error(
            `${JOB_NAME}: app prune failed: ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
        }

        try {
          await linkAppsToTheirCloudResources(deadline);
        } catch (err) {
          logger.error(
            `${JOB_NAME}: tying apps to the cloud resources they run as failed: ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
        }
      }

      let totalDeleted: number = 0;
      let totalResources: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedResources: Array<CloudResource> =
          await CloudResourceService.findBy({
            query: {
              // Only environments have instances.
              cloudResourceKind: CloudResourceKind.Environment,
              otelCollectorStatus: "connected",
              ...(afterId
                ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
                : {}),
            },
            select: {
              _id: true,
              lastSeenAt: true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            skip: 0,
            limit: LIMIT_MAX,
            props: { isRoot: true },
          });

        if (connectedResources.length === 0) {
          break;
        }

        totalResources += connectedResources.length;

        // One statement for the whole page, not one per environment (#12362).
        const cutoffs: Array<CloudResourceStaleCutoff> = [];

        for (const resource of connectedResources) {
          if (!resource._id) {
            continue;
          }

          cutoffs.push({
            cloudResourceId: new ObjectID(resource._id.toString()),
            // Anchored to this environment's lastSeenAt (see header).
            olderThan: CloudResourceInstanceService.getStaleThresholdDate(
              resource.lastSeenAt || undefined,
            ),
          });
        }

        try {
          totalDeleted +=
            await CloudResourceInstanceService.deleteStaleForResources(cutoffs);
        } catch (err) {
          logger.error(
            `${JOB_NAME}: deleteStaleForResources failed for ${cutoffs.length} cloud environment(s): ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
        }

        const lastId: string | undefined =
          connectedResources[connectedResources.length - 1]?._id?.toString();

        if (connectedResources.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      if (totalDeleted > 0) {
        logger.debug(
          `${JOB_NAME}: pruned ${totalDeleted} stale CloudResourceInstance row(s) across ${totalResources} connected cloud environment(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `${JOB_NAME} cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
