import NetworkDeviceService from "../../Services/NetworkDeviceService";
import { ProbeConnectionStatus } from "../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../Types/ObjectID";
import ProbeBehindUtil, {
  ProbeLateDevicePollsRead,
} from "../../../Types/Probe/ProbeBehind";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  ProbeDevicePollCopy,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import {
  ProbeReplicaDiagnostics,
  getReplicaHeardAtMs,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import ProbeWorkRefusalsUtil from "../../../Types/Probe/ProbeWorkRefusals";
import logger from "../Logger";
import ProbeDevicePollRate from "./ProbeDevicePollRate";
import ProbeReplicaDiagnosticsStore from "./ProbeReplicaDiagnosticsStore";
import ProbeSchedulingFleetMetrics from "./ProbeSchedulingFleetMetrics";

/*
 * WHAT A PROBE BEHIND ON ITS NETWORK DEVICES NEEDS TO KEEP UP (#11880), for
 * its page, for the notice its owners get (NetworkDeviceProbeBehindNotice),
 * and - for a global probe, which has no page in a project - for OneUptime
 * Health in the Admin Dashboard (GlobalProbesBehind).
 *
 * Reads what ProbeDevicePollCapacity sizes it by: how many polls its devices
 * ask for a minute (NetworkDeviceService.getDevicePollDemand), how many it
 * polled a minute since it fell behind (ProbeDevicePollRate), and how many
 * each of its copies may poll at once (ProbeReplicaDiagnosticsStore) - the
 * copies heard from in the last LIVE_COPY_WITHIN_MS, so a pod that went in a
 * rolling restart is not counted beside the one that took its place.
 *
 * Null for a probe that is not connected and behind on its devices: there
 * is nothing to size. Unknown while OneUptime answers most probes' requests
 * for work busy (ProbeWorkRefusals): the probe polls what it is handed, and
 * what it polled says nothing of what it could. Never throws.
 */

// A copy heard from on /alive within this is running.
export const LIVE_COPY_WITHIN_MS: number = 3 * 60 * 1000;

export interface ProbeDevicePollCapacityProbe extends ProbeLateDevicePollsRead {
  connectionStatus?: ProbeConnectionStatus | undefined;
}

export default class ProbeDevicePollCapacityReader {
  public static async read(data: {
    probeId: ObjectID;
    probe: ProbeDevicePollCapacityProbe;
    now: Date;
  }): Promise<ProbeDevicePollCapacity | null> {
    const behindSince: Date | null = ProbeBehindUtil.getDevicePollsBehindSince(
      data.probe,
    );

    if (
      !behindSince ||
      data.probe.connectionStatus !== ProbeConnectionStatus.Connected
    ) {
      return null;
    }

    try {
      const refusedSince: string | null = ProbeWorkRefusalsUtil.getWorkStatus(
        await ProbeSchedulingFleetMetrics.readWorkRefusals(),
        data.now,
      ).refusedSince;

      if (refusedSince) {
        return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
      }

      const demand: { deviceCount: number; pollsDuePerMinute: number } =
        await NetworkDeviceService.getDevicePollDemand({
          probeId: data.probeId,
        });

      const pollsPerMinute: number | null =
        await ProbeDevicePollRate.getPollsPerMinute({
          probeId: data.probeId,
          since: behindSince,
          now: data.now,
        });

      const replicas: Array<ProbeReplicaDiagnostics> =
        await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
          data.probeId,
          data.now,
        );

      return ProbeDevicePollCapacityUtil.assess({
        deviceCount: demand.deviceCount,
        pollsDuePerMinute: demand.pollsDuePerMinute,
        pollsPerMinute: pollsPerMinute,
        copies: ProbeDevicePollCapacityReader.getLiveCopies(replicas, data.now),
      });
    } catch (err) {
      logger.error(
        `Could not work out how many network devices probe ${data.probeId.toString()} needs to poll at once.`,
      );
      logger.error(err);
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }
  }

  // The copies that said how many they may poll at once, heard from lately.
  public static getLiveCopies(
    replicas: Array<ProbeReplicaDiagnostics>,
    now: Date,
  ): Array<ProbeDevicePollCopy> {
    return replicas
      .filter((replica: ProbeReplicaDiagnostics): boolean => {
        // When OneUptime heard from it, on its own clock (#12967).
        const heardAtMs: number = getReplicaHeardAtMs(replica);

        return (
          Number.isFinite(heardAtMs) &&
          now.getTime() - heardAtMs <= LIVE_COPY_WITHIN_MS &&
          Number.isFinite(replica.devicePollSlotsTotal) &&
          replica.devicePollSlotsTotal > 0
        );
      })
      .map((replica: ProbeReplicaDiagnostics): ProbeDevicePollCopy => {
        return {
          pollsAtOnce: replica.devicePollSlotsTotal,
          isSaturated: replica.devicePollSaturated === true,
        };
      });
  }
}
