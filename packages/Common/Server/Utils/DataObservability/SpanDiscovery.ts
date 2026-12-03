import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import TableUsageDiscovery from "./TableUsageDiscovery";
import TraceJobDiscovery from "./TraceJobDiscovery";

/*
 * WHAT A PROJECT'S SPANS SAY ABOUT ITS DATA, EVERY FIFTEEN MINUTES
 * (DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB): which services read and
 * write each table (TableUsageDiscovery), and which jobs ran
 * (TraceJobDiscovery).
 *
 * The jobs are read whether or not the table usage could be: a read of the
 * table usage that ran out of time used to fail the whole job before the
 * jobs were looked at (#12348). The table usage's error still fails the
 * job, once the jobs are read.
 */
export default class SpanDiscovery {
  public static async discoverProject(projectId: ObjectID): Promise<void> {
    let tableUsageError: unknown = null;

    try {
      await TableUsageDiscovery.discoverProject({
        projectId,
        now: OneUptimeDate.getCurrentDate(),
      });
    } catch (error) {
      tableUsageError = error;
      logger.error(
        `Data Observability: could not read which services use the tables of project ${projectId.toString()}; its jobs are read all the same.`,
      );
      logger.error(error);
    }

    await TraceJobDiscovery.discoverProject({
      projectId,
      now: OneUptimeDate.getCurrentDate(),
    });

    if (tableUsageError) {
      throw tableUsageError;
    }
  }
}
