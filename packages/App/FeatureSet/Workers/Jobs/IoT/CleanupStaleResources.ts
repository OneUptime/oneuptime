import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import IoTDeviceService from "Common/Server/Services/IoTDeviceService";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * IoT:CleanupStaleResources
 *
 * Runs every 5 minutes. Two steps:
 *   1. Mark fleets as disconnected if they have not been seen for
 *      15 minutes (IoTFleetService.markDisconnectedFleets — this cron
 *      is its only scheduled caller). The threshold is 3x the ingest
 *      maintenance fence TTL: lastSeenAt is legitimately up to ~5
 *      minutes stale during continuous telemetry (Redis fence), so a
 *      threshold equal to the fence flaps healthy fleets between
 *      connected and disconnected. Net SLA: the list-page status pill
 *      flips to Disconnected ≤ ~20 minutes after the agent dies.
 *   2. For each CONNECTED fleet, age out IoTDevice inventory rows
 *      whose last snapshot is older than the stale threshold:
 *      REGISTERED devices (an IoTDeviceCredential row on the same
 *      fleet + externalId) are flipped to Down — registration marks
 *      them as expected, so a silent device stays visible as offline —
 *      while unregistered devices are hard-deleted as before. Threshold
 *      and split both live in IoTDeviceService (getStaleThresholdDate /
 *      deleteStaleForFleet — default 15 minutes = 3x the snapshot
 *      interval; override with IOT_INVENTORY_STALE_MINUTES, minimum 5)
 *      so this cron carries no duplicate policy. The cutoff is anchored
 *      to each fleet's own lastSeenAt rather than wall-clock now:
 *      inventory rows ride the slower snapshot clock, so with the
 *      disconnect and prune thresholds both at 15 minutes a wall-clock
 *      cutoff could wipe the last-known inventory of a still-connected
 *      fleet late in an outage. Anchoring freezes the prune clock.
 *
 * Skipping disconnected fleets is deliberate: during a transient agent
 * outage we want to preserve the last-known inventory rather than wipe
 * the overview page. When the agent reconnects, the next snapshot
 * refreshes lastSeenAt and the rows become live again.
 * ------------------------------------------------------------------
 */

RunCron(
  "IoT:CleanupStaleResources",
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    // A step that fails ends the run as failed once every step ran (#12930).
    try {
      try {
        await IoTFleetService.markDisconnectedFleets();
      } catch (err) {
        logger.error(
          `IoT:CleanupStaleResources: markDisconnectedFleets failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      let totalDeleted: number = 0;
      let totalMarkedOffline: number = 0;
      let totalFleets: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedFleets: Array<IoTFleet> = await IoTFleetService.findBy({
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

        if (connectedFleets.length === 0) {
          break;
        }

        totalFleets += connectedFleets.length;

        for (const fleet of connectedFleets) {
          if (deadline.hasPassed()) {
            break;
          }

          if (!fleet._id) {
            continue;
          }

          const cutoff: Date = IoTDeviceService.getStaleThresholdDate(
            fleet.lastSeenAt || undefined,
          );

          try {
            const result: { deleted: number; markedOffline: number } =
              await IoTDeviceService.deleteStaleForFleet({
                iotFleetId: new ObjectID(fleet._id.toString()),
                olderThan: cutoff,
              });
            totalDeleted += result.deleted;
            totalMarkedOffline += result.markedOffline;
          } catch (err) {
            logger.error(
              `IoT:CleanupStaleResources: stale inventory cleanup failed for fleet ${fleet._id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
            report.failed(err);
          }
        }

        const lastId: string | undefined =
          connectedFleets[connectedFleets.length - 1]?._id?.toString();

        if (connectedFleets.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      if (totalDeleted > 0 || totalMarkedOffline > 0) {
        logger.debug(
          `IoT:CleanupStaleResources: pruned ${totalDeleted} unregistered and marked ${totalMarkedOffline} registered IoTDevice row(s) offline across ${totalFleets} fleet(s)`,
        );
      }
    } catch (err) {
      logger.error(
        `IoT:CleanupStaleResources cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
