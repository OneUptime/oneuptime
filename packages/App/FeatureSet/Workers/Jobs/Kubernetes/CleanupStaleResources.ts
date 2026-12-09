import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import KubernetesClusterService from "Common/Server/Services/KubernetesClusterService";
import KubernetesResourceService from "Common/Server/Services/KubernetesResourceService";
import KubernetesContainerService from "Common/Server/Services/KubernetesContainerService";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * Kubernetes:CleanupStaleResources
 *
 * Runs every 5 minutes. Two steps:
 *   1. Mark clusters as disconnected if they have not been seen for
 *      15 minutes (existing KubernetesClusterService method; 3x the
 *      ingest maintenance fence TTL so healthy clusters never flap).
 *   2. For each CONNECTED cluster, hard-delete KubernetesResource
 *      rows whose last snapshot is older than the stale threshold
 *      (default 15 minutes = 3x snapshot interval; override with
 *      K8S_INVENTORY_STALE_MINUTES, minimum 5). A row whose agent says
 *      it sends the object less often - a watched kind, resynced
 *      hourly (refreshIntervalMinutes, #12488) - is kept three of its
 *      intervals instead, when that is longer.
 *
 * Skipping disconnected clusters is deliberate: during a transient
 * agent outage we want to preserve the last-known inventory rather
 * than wipe the overview page. When the agent reconnects, the next
 * snapshot refreshes lastSeenAt and the rows become live again.
 * ------------------------------------------------------------------
 */

RunCron(
  "Kubernetes:CleanupStaleResources",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    // A step that fails ends the run as failed once every step ran (#12930).
    try {
      try {
        await KubernetesClusterService.markDisconnectedClusters();
      } catch (err) {
        logger.error(
          `CleanupStaleResources: markDisconnectedClusters failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      let totalDeleted: number = 0;
      let totalContainersDeleted: number = 0;
      let totalClusters: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedClusters: Array<KubernetesCluster> =
          await KubernetesClusterService.findBy({
            query: {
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

        if (connectedClusters.length === 0) {
          break;
        }

        totalClusters += connectedClusters.length;

        for (const cluster of connectedClusters) {
          if (deadline.hasPassed()) {
            break;
          }

          if (!cluster._id) {
            continue;
          }

          const clusterId: ObjectID = new ObjectID(cluster._id.toString());
          const cutoff: Date = KubernetesResourceService.getStaleThresholdDate(
            cluster.lastSeenAt || undefined,
          );

          try {
            const deleted: number =
              await KubernetesResourceService.deleteStaleForCluster({
                kubernetesClusterId: clusterId,
                olderThan: cutoff,
              });
            totalDeleted += deleted;
          } catch (err) {
            logger.error(
              `CleanupStaleResources: deleteStaleForCluster failed for cluster ${cluster._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
            report.failed(err);
          }

          try {
            const deletedContainers: number =
              await KubernetesContainerService.deleteStaleForCluster({
                kubernetesClusterId: clusterId,
                olderThan: cutoff,
              });
            totalContainersDeleted += deletedContainers;
          } catch (err) {
            logger.error(
              `CleanupStaleResources: container deleteStaleForCluster failed for cluster ${cluster._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
            report.failed(err);
          }
        }

        const lastId: string | undefined =
          connectedClusters[connectedClusters.length - 1]?._id?.toString();

        if (connectedClusters.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      if (totalDeleted > 0 || totalContainersDeleted > 0) {
        logger.debug(
          `CleanupStaleResources: pruned ${totalDeleted} stale KubernetesResource row(s) and ${totalContainersDeleted} KubernetesContainer row(s) across ${totalClusters} cluster(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `CleanupStaleResources cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
