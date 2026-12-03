import Redis, { ClientType } from "../../Infrastructure/Redis";
import ProbeService from "../../Services/ProbeService";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import ProbeBehindUtil from "../../../Types/Probe/ProbeBehind";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import logger from "../Logger";
import ProbeDevicePollCapacityReader from "../Probe/ProbeDevicePollCapacityReader";
import NetworkDeviceStalePoll, {
  StalePollProbe,
} from "./NetworkDeviceStalePoll";

/*
 * TELLING A PROBE'S OWNERS, ONCE, THAT IT IS HOLDING ITS DEVICES' MONITORS
 * BACK.
 *
 * While a probe is connected and behind on its network device polls, the
 * devices waiting in its queue are not called unreachable when they go
 * their window without a poll (NetworkDeviceStalePoll): their monitors keep
 * the status of their last poll until the probe gets to them. That is
 * right for the devices, and it pages nobody - so somebody has to hear that
 * the probe is behind, and that its devices' monitors are waiting on it.
 *
 * The first time in a spell that the stale check holds a device back for a
 * probe (NetworkDeviceMonitor:CheckStalePolls), the probe's owners - or the
 * project's owners when it has none - are told, under "Probe status
 * changed": "[Probe Behind] <probe>", how far behind it is, how many of its
 * devices wait, how many it polls a minute against how many it needs to and
 * what to set to keep up, when OneUptime can tell
 * (ProbeDevicePollCapacityReader, #11880), and that its page says what lets
 * it catch up (ProbeService.notifyOwnersOnStatusChange). A global probe's
 * are not: master admins are told of those (GlobalProbesBehind,
 * ServerAlerts).
 *
 * A spell is named by when the probe fell behind
 * (ProbeBehindUtil.getDevicePollsBehindSince, which Probe:UpdateBehind keeps
 * until the probe has been on time for two minutes). The spell is taken
 * with SET NX before anyone is told, so of two runs at once only one tells,
 * and a run that stops after taking it tells nobody again: told once at
 * most. A probe that catches up and falls behind again is a new spell, told
 * of in turn. Without Redis nothing is taken, and nobody is told: a run that
 * cannot remember telling would tell every five minutes.
 */

const KEY_PREFIX: string = "network-device-probe-behind-told:";

// Long enough to outlive any spell worth the name.
export const PROBE_BEHIND_NOTICE_TTL_SECONDS: number =
  OneUptimeDate.getSecondsInDays(30);

export default class NetworkDeviceProbeBehindNotice {
  public static getKey(probeId: ObjectID | string, behindSince: Date): string {
    return `${KEY_PREFIX}${probeId.toString()}:${behindSince.toISOString()}`;
  }

  /*
   * Tells the probe's owners that the monitors of `waitingDeviceCount` of
   * its devices wait for it - unless they were told for the spell it is in,
   * it is not behind, or nothing waits. Whether this call told them. Never
   * throws: a notice that fails leaves the stale check to go on.
   */
  public static async tellOnce(data: {
    probeId: ObjectID;
    probe: StalePollProbe;
    waitingDeviceCount: number;
  }): Promise<boolean> {
    const behindSince: Date | null = ProbeBehindUtil.getDevicePollsBehindSince(
      data.probe,
    );

    if (!behindSince || data.waitingDeviceCount <= 0) {
      return false;
    }

    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        logger.debug(
          `Probe ${data.probeId.toString()} is holding back its network devices' monitors, but Redis is not connected, so its owners are not told until it is.`,
        );
        return false;
      }

      const taken: string | null = await client.set(
        NetworkDeviceProbeBehindNotice.getKey(data.probeId, behindSince),
        "1",
        "EX",
        PROBE_BEHIND_NOTICE_TTL_SECONDS,
        "NX",
      );

      if (taken !== "OK") {
        return false;
      }
    } catch (err) {
      logger.error(
        `Could not record that the owners of probe ${data.probeId.toString()} are told it is behind; they are told on a later run.`,
      );
      logger.error(err);
      return false;
    }

    const behindByMs: number | null = ProbeBehindUtil.getDevicePollsBehindByMs(
      data.probe,
    );

    // What it needs to keep up, when OneUptime can tell. Never throws.
    const capacity: ProbeDevicePollCapacity | null =
      await ProbeDevicePollCapacityReader.read({
        probeId: data.probeId,
        probe: data.probe,
        now: OneUptimeDate.getCurrentDate(),
      });

    try {
      await ProbeService.notifyOwnersOnStatusChange({
        probeId: data.probeId,
        devicePollsBehind: {
          behindSince: behindSince,
          behindBy:
            behindByMs === null
              ? undefined
              : NetworkDeviceStalePoll.describeBehindBy(behindByMs),
          waitingDeviceCount: data.waitingDeviceCount,
          capacity:
            capacity &&
            capacity.verdict !== ProbeDevicePollCapacityVerdict.Unknown
              ? capacity
              : undefined,
        },
      });
    } catch (err) {
      logger.error(
        `Could not tell the owners of probe ${data.probeId.toString()} that it is behind on its network device polls.`,
      );
      logger.error(err);
    }

    return true;
  }
}
