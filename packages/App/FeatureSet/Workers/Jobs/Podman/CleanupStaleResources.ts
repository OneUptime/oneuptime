import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import logger from "Common/Server/Utils/Logger";
import PodmanHostService from "Common/Server/Services/PodmanHostService";
import PodmanResourceService, {
  PodmanHostInventoryCounts,
} from "Common/Server/Services/PodmanResourceService";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * Podman:CleanupStaleResources
 *
 * Runs every 5 minutes. Two responsibilities:
 *
 *   1. Hard-delete PodmanResource rows whose last snapshot is older
 *      than the stale threshold. Skipping disconnected hosts is
 *      deliberate — a transient agent outage shouldn't wipe the
 *      last-known inventory.
 *
 *   2. Refresh PodmanHost.containersRunning / Stopped / Paused from
 *      the live inventory so the Hosts list and Podman Hosts widget
 *      show accurate numbers without doing a SQL aggregation per
 *      render.
 *
 * Marking disconnected hosts happens first in this cron via
 * PodmanHostService.markDisconnectedHosts, so the inventory pruning
 * below respects the freshly updated status.
 * ------------------------------------------------------------------
 */

RunCron(
  "Podman:CleanupStaleResources",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    try {
      try {
        await PodmanHostService.markDisconnectedHosts();
      } catch (err) {
        logger.error(
          `Podman:CleanupStaleResources: markDisconnectedHosts failed: ${err instanceof Error ? err.message : String(err)}`,
        );
      }

      let totalDeleted: number = 0;
      let totalHosts: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedHosts: Array<PodmanHost> =
          await PodmanHostService.findBy({
            query: {
              otelCollectorStatus: "connected",
              ...(afterId
                ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
                : {}),
            },
            select: {
              _id: true,
              projectId: true,
              lastSeenAt: true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            skip: 0,
            limit: LIMIT_MAX,
            props: { isRoot: true },
          });

        if (connectedHosts.length === 0) {
          break;
        }

        totalHosts += connectedHosts.length;

        for (const host of connectedHosts) {
          if (deadline.hasPassed()) {
            break;
          }

          if (!host._id || !host.projectId) {
            continue;
          }

          const hostId: ObjectID = new ObjectID(host._id.toString());
          const projectId: ObjectID = new ObjectID(host.projectId.toString());
          const cutoff: Date = PodmanResourceService.getStaleThresholdDate(
            host.lastSeenAt || undefined,
          );

          try {
            const deleted: number =
              await PodmanResourceService.deleteStaleForHost({
                podmanHostId: hostId,
                olderThan: cutoff,
              });
            totalDeleted += deleted;
          } catch (err) {
            logger.error(
              `Podman:CleanupStaleResources: deleteStaleForHost failed for host ${host._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }

          try {
            const counts: PodmanHostInventoryCounts =
              await PodmanResourceService.getContainerCountsForHost({
                projectId,
                podmanHostId: hostId,
              });

            await PodmanHostService.updateOneById({
              id: hostId,
              data: {
                containersRunning: counts.containersRunning,
                containersStopped: counts.containersStopped,
                containersPaused: counts.containersPaused,
              },
              props: { isRoot: true },
            });
          } catch (err) {
            logger.error(
              `Podman:CleanupStaleResources: cached count refresh failed for host ${host._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }

        const lastId: string | undefined =
          connectedHosts[connectedHosts.length - 1]?._id?.toString();

        if (connectedHosts.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      if (totalDeleted > 0) {
        logger.debug(
          `Podman:CleanupStaleResources: pruned ${totalDeleted} stale PodmanResource row(s) across ${totalHosts} host(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `Podman:CleanupStaleResources cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  },
);
