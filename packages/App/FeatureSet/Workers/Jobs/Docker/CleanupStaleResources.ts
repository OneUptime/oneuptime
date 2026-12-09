import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import DockerHostService from "Common/Server/Services/DockerHostService";
import DockerResourceService from "Common/Server/Services/DockerResourceService";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { HostStaleCutoff } from "Common/Server/Utils/Database/HostInventorySweep";

/*
 * ------------------------------------------------------------------
 * Docker:CleanupStaleResources
 *
 * Runs every 5 minutes. Two responsibilities:
 *
 *   1. Hard-delete DockerResource rows whose last snapshot is older
 *      than the stale threshold. Skipping disconnected hosts is
 *      deliberate — a transient agent outage shouldn't wipe the
 *      last-known inventory.
 *
 *   2. Refresh DockerHost.containersRunning / Stopped / Paused from
 *      the live inventory so the Hosts list and Docker Hosts widget
 *      show accurate numbers without doing a SQL aggregation per
 *      render.
 *
 * Both take one statement for each page of up to 10,000 connected
 * hosts, not three for each host, and a host's counts are written only
 * when they moved (#12362, HostInventorySweep).
 *
 * Marking disconnected hosts happens first in this cron via
 * DockerHostService.markDisconnectedHosts, so the inventory pruning
 * below respects the freshly updated status.
 * ------------------------------------------------------------------
 */

RunCron(
  "Docker:CleanupStaleResources",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    // A step that fails ends the run as failed once every step ran (#12930).
    try {
      try {
        await DockerHostService.markDisconnectedHosts();
      } catch (err) {
        logger.error(
          `Docker:CleanupStaleResources: markDisconnectedHosts failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      let totalDeleted: number = 0;
      let totalHosts: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedHosts: Array<DockerHost> =
          await DockerHostService.findBy({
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

        if (connectedHosts.length === 0) {
          break;
        }

        totalHosts += connectedHosts.length;

        const cutoffs: Array<HostStaleCutoff> = [];

        for (const host of connectedHosts) {
          if (!host._id) {
            continue;
          }

          cutoffs.push({
            hostId: new ObjectID(host._id.toString()),
            olderThan: DockerResourceService.getStaleThresholdDate(
              host.lastSeenAt || undefined,
            ),
          });
        }

        try {
          totalDeleted +=
            await DockerResourceService.deleteStaleForHosts(cutoffs);
        } catch (err) {
          logger.error(
            `Docker:CleanupStaleResources: deleteStaleForHosts failed for ${cutoffs.length} host(s): ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
        }

        try {
          await DockerResourceService.refreshContainerCountsForHosts(
            cutoffs.map((cutoff: HostStaleCutoff): ObjectID => {
              return cutoff.hostId;
            }),
          );
        } catch (err) {
          logger.error(
            `Docker:CleanupStaleResources: cached count refresh failed for ${cutoffs.length} host(s): ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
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
          `Docker:CleanupStaleResources: pruned ${totalDeleted} stale DockerResource row(s) across ${totalHosts} host(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `Docker:CleanupStaleResources cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
