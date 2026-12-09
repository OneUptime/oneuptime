import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import CephClusterService from "Common/Server/Services/CephClusterService";
import CephResourceService from "Common/Server/Services/CephResourceService";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * Ceph:CleanupStaleResources
 *
 * Runs every 5 minutes. Two steps:
 *   1. Mark clusters as disconnected if they have not been seen for
 *      15 minutes (CephClusterService.markDisconnectedClusters — this
 *      cron is its only scheduled caller). The threshold is 3x the
 *      ingest maintenance fence TTL: lastSeenAt is legitimately up to
 *      ~5 minutes stale during continuous telemetry (Redis fence), so
 *      a threshold equal to the fence flaps healthy clusters between
 *      connected and disconnected. Net SLA: the list-page status pill
 *      flips to Disconnected ≤ ~20 minutes after the agent dies.
 *   2. For each CONNECTED cluster, hard-delete CephResource
 *      inventory rows whose last snapshot is older than the stale
 *      threshold. Threshold and delete both live in
 *      CephResourceService (getStaleThresholdDate /
 *      deleteStaleForCluster — default 15 minutes = 3x the snapshot
 *      interval; override with CEPH_INVENTORY_STALE_MINUTES, minimum
 *      5) so this cron carries no duplicate policy. The cutoff is
 *      anchored to each cluster's own lastSeenAt rather than wall-clock
 *      now: inventory rows ride the slower snapshot clock, so with the
 *      disconnect and prune thresholds both at 15 minutes a wall-clock
 *      cutoff could wipe the last-known inventory of a still-connected
 *      cluster late in an outage. Anchoring freezes the prune clock.
 *
 * Skipping disconnected clusters is deliberate: during a transient
 * agent outage we want to preserve the last-known inventory rather
 * than wipe the overview page. When the agent reconnects, the next
 * snapshot refreshes lastSeenAt and the rows become live again.
 * ------------------------------------------------------------------
 */

RunCron(
  "Ceph:CleanupStaleResources",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    // A step that fails ends the run as failed once every step ran (#12930).
    try {
      try {
        await CephClusterService.markDisconnectedClusters();
      } catch (err) {
        logger.error(
          `Ceph:CleanupStaleResources: markDisconnectedClusters failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      let totalDeleted: number = 0;
      let totalClusters: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedClusters: Array<CephCluster> =
          await CephClusterService.findBy({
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

          const cutoff: Date = CephResourceService.getStaleThresholdDate(
            cluster.lastSeenAt || undefined,
          );

          try {
            totalDeleted += await CephResourceService.deleteStaleForCluster({
              cephClusterId: new ObjectID(cluster._id.toString()),
              olderThan: cutoff,
            });
          } catch (err) {
            logger.error(
              `Ceph:CleanupStaleResources: stale inventory delete failed for cluster ${cluster._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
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

      if (totalDeleted > 0) {
        logger.debug(
          `Ceph:CleanupStaleResources: pruned ${totalDeleted} stale CephResource row(s) across ${totalClusters} cluster(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `Ceph:CleanupStaleResources cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
