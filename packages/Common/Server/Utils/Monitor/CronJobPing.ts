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
 * and saves it. The ingest worker calls it before the monitor is evaluated.
 *
 * With incoming request coalescing on (the default), a monitor's pings are
 * worked through one at a time and in the order they arrived
 * (ProcessIncomingRequestIngest). A ping can still come here twice - its
 * evaluation could not get the monitor's lock and is tried again - and with
 * coalescing off (INCOMING_REQUEST_INGEST_COALESCE_ENABLED=false) pings are
 * taken in no particular order. CronJobRunStateUtil.applyPing leaves the
 * state as it was for a ping no later than the last one heard, and nothing
 * is written then.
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
    const stored: CronJobRunState = await CronJobPing.readState(data.monitorId);

    const state: CronJobRunState = CronJobRunStateUtil.applyPing({
      state: stored,
      event: data.event,
      receivedAt: data.receivedAt,
      exitCode: data.exitCode,
    });

    // A repeated or late ping changes nothing (applyPing): nothing to save.
    if (state === stored) {
      return state;
    }

    await MonitorService.updateColumnsByIdWithoutHooks({
      id: data.monitorId,
      data: {
        cronJobRunState: CronJobRunStateUtil.toJSON(state),
      } as any,
    });

    return state;
  }
}
