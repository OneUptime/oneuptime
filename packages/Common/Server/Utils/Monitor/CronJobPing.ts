import Monitor from "../../../Models/DatabaseModels/Monitor";
import CronJobRunState, {
  CronJobPingEvent,
  CronJobRunStateUtil,
} from "../../../Types/Monitor/CronJobMonitor/CronJobRunState";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import MonitorService from "../../Services/MonitorService";

/*
 * Folds a Cron Job ping into its monitor's run state (Monitor.cronJobRunState)
 * and saves it. The ingest worker calls it once per ping, before the monitor
 * is evaluated; a monitor's pings are worked through one at a time and in the
 * order they arrived (ProcessIncomingRequestIngest), so the read and the
 * write here never race another ping of the same monitor.
 */
export default class CronJobPing {
  public static async readState(monitorId: ObjectID): Promise<CronJobRunState> {
    const monitor: Monitor | null = await MonitorService.findOneById({
      id: monitorId,
      select: {
        cronJobRunState: true,
      },
      props: {
        isRoot: true,
      },
    });

    return CronJobRunStateUtil.fromJSON(
      monitor?.cronJobRunState as JSONObject | undefined,
    );
  }

  public static async record(data: {
    monitorId: ObjectID;
    event: CronJobPingEvent;
    receivedAt: Date;
    exitCode?: number | undefined;
  }): Promise<CronJobRunState> {
    const state: CronJobRunState = CronJobRunStateUtil.applyPing({
      state: await CronJobPing.readState(data.monitorId),
      event: data.event,
      receivedAt: data.receivedAt,
      exitCode: data.exitCode,
    });

    await MonitorService.updateColumnsByIdWithoutHooks({
      id: data.monitorId,
      data: {
        cronJobRunState: CronJobRunStateUtil.toJSON(state),
      } as any,
    });

    return state;
  }
}
