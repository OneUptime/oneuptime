import MonitorProbeService from "Common/Server/Services/MonitorProbeService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ObjectID from "Common/Types/ObjectID";

/*
 * Combined cap for a probe's KEDA pending-work count (classic monitors plus
 * due network-device polls). Matches PENDING_MONITOR_PROBE_COUNT_CAP and
 * PENDING_NETWORK_DEVICE_POLL_COUNT_CAP so autoscaling sees backlogs from
 * either workload without unbounded scans (#11921).
 */
export const PENDING_PROBE_WORK_COUNT_CAP: number = 10000;

export default class ProbePendingWorkCount {
  public static async countDueForProbe(data: {
    probeId: ObjectID;
    dueAt: Date;
  }): Promise<number> {
    const monitorCount: number =
      await MonitorProbeService.countMonitorProbesDueForProbing({
        probeId: data.probeId,
        dueAt: data.dueAt,
      });

    const normalizedMonitorCount: number = Math.max(
      0,
      Number(monitorCount) || 0,
    );
    const remainingCap: number =
      PENDING_PROBE_WORK_COUNT_CAP - normalizedMonitorCount;

    if (remainingCap <= 0) {
      return Math.min(normalizedMonitorCount, PENDING_PROBE_WORK_COUNT_CAP);
    }

    const networkDeviceCount: number =
      await NetworkDeviceService.countDevicesDueForPolling({
        probeId: data.probeId,
        dueAt: data.dueAt,
        limit: remainingCap,
      });

    const normalizedDeviceCount: number = Math.max(
      0,
      Number(networkDeviceCount) || 0,
    );

    return Math.min(
      normalizedMonitorCount + normalizedDeviceCount,
      PENDING_PROBE_WORK_COUNT_CAP,
    );
  }
}
