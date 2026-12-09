import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import ServerlessFunctionService from "Common/Server/Services/ServerlessFunctionService";
import ServerlessFunctionInstanceService, {
  ServerlessFunctionStaleCutoff,
} from "Common/Server/Services/ServerlessFunctionInstanceService";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * ------------------------------------------------------------------
 * Serverless:CleanupStaleResources
 *
 * Runs every 5 minutes. Two steps:
 *   1. Flip serverless functions to "disconnected" when telemetry has
 *      stopped arriving. ServerlessFunctionService.markDisconnectedFunctions
 *      was written but never scheduled — verified: this cron is its
 *      only scheduled caller in the repo — so until now every function's
 *      status pill read "Connected" forever, including functions that
 *      had been deleted from the cloud account months earlier. The
 *      15-minute threshold and the reason it must stay well above the
 *      5-minute OTel ingest maintenance fence both live in that
 *      service, so this cron carries no duplicate policy. Every other
 *      pillar has the identical sweeper (Docker / IoT / Proxmox / Ceph /
 *      DockerSwarm / Host / RUM / Cloud).
 *   2. For each CONNECTED function, hard-delete ServerlessFunctionInstance
 *      rows (warm execution environments, faas.instance) whose
 *      lastSeenAt is older than the stale threshold. FaaS platforms
 *      recycle environments constantly — every cold start mints a new
 *      one and nothing ever reports the old one as retired; it just
 *      stops sending — so without this the Instances tab counts every
 *      environment that ever ran the function. One statement prunes a
 *      whole page of up to 10,000 functions, each against its own
 *      cutoff (#12362). Threshold and delete both live in
 *      ServerlessFunctionInstanceService
 *      (getStaleThresholdDate / deleteStaleForFunctions — default 15
 *      minutes = 3x the ingest fence; override with
 *      SERVERLESS_INSTANCE_STALE_MINUTES, minimum 10) so this cron
 *      carries no duplicate policy. The cutoff is anchored to each
 *      function's own lastSeenAt rather than wall-clock now: instance
 *      rows and the function row are refreshed on the same fence-gated
 *      ingest path, so when invocations stop both go stale together,
 *      and with the disconnect and prune thresholds both at 15 minutes
 *      a wall-clock cutoff could wipe the last-known instance list of a
 *      still-"connected" function on the tick just before step 1 would
 *      have flipped it. Anchoring freezes the prune clock at the last
 *      telemetry the function actually sent.
 *
 * Skipping disconnected functions is deliberate: a function that is
 * merely idle (no invocations for a while) should keep its last-known
 * inventory rather than have the overview page wiped. When invocations
 * resume, the next batch refreshes lastSeenAt on the function and on
 * every environment that is still warm, and only the environments that
 * were really recycled age out on the following tick.
 * ------------------------------------------------------------------
 */

const JOB_NAME: string = "Serverless:CleanupStaleResources";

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
        await ServerlessFunctionService.markDisconnectedFunctions();
      } catch (err) {
        logger.error(
          `${JOB_NAME}: markDisconnectedFunctions failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        report.failed(err);
      }

      let totalDeleted: number = 0;
      let totalFunctions: number = 0;
      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const connectedFunctions: Array<ServerlessFunction> =
          await ServerlessFunctionService.findBy({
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

        if (connectedFunctions.length === 0) {
          break;
        }

        totalFunctions += connectedFunctions.length;

        // One statement for the whole page, not one per function (#12362).
        const cutoffs: Array<ServerlessFunctionStaleCutoff> = [];

        for (const serverlessFunction of connectedFunctions) {
          if (!serverlessFunction._id) {
            continue;
          }

          cutoffs.push({
            serverlessFunctionId: new ObjectID(
              serverlessFunction._id.toString(),
            ),
            olderThan: ServerlessFunctionInstanceService.getStaleThresholdDate(
              serverlessFunction.lastSeenAt || undefined,
            ),
          });
        }

        try {
          totalDeleted +=
            await ServerlessFunctionInstanceService.deleteStaleForFunctions(
              cutoffs,
            );
        } catch (err) {
          logger.error(
            `${JOB_NAME}: deleteStaleForFunctions failed for ${cutoffs.length} serverless function(s): ${err instanceof Error ? err.message : String(err)}`,
          );
          report.failed(err);
        }

        const lastId: string | undefined =
          connectedFunctions[connectedFunctions.length - 1]?._id?.toString();

        if (connectedFunctions.length < LIMIT_MAX || !lastId) {
          break;
        }

        afterId = lastId;
      }

      if (totalDeleted > 0) {
        logger.debug(
          `${JOB_NAME}: pruned ${totalDeleted} stale ServerlessFunctionInstance row(s) across ${totalFunctions} connected serverless function(s)`,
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
