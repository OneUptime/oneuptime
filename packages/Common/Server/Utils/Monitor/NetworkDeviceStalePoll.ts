import { ProbeConnectionStatus } from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../Types/ObjectID";
import { NetworkDeviceMonitoringMethodUtil } from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ProbeBehindUtil, {
  ProbeBehindBy,
  ProbeBehindByUnit,
} from "../../../Types/Probe/ProbeBehind";
import DeviceReachabilityUtil, {
  DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES,
  DEVICE_MIN_STALE_WINDOW_IN_MINUTES,
  DEVICE_MISSED_POLL_ALLOWANCE,
} from "../../../Utils/NetworkDevice/DeviceReachabilityUtil";

/*
 * WHEN A NETWORK DEVICE'S POLLS STOP, ITS MONITORS SAY SO.
 *
 * A Network Device monitor is evaluated on each poll of its device
 * (NetworkDeviceWalkUtil) and on each trap - and on nothing else. When the
 * polls stopped (its probe went down or fell behind, or polling was turned
 * off, or the device lost its probe), nothing evaluated the monitor again:
 * it kept the status of its last poll, "Device unreachable" never fired, and
 * a dead link read green.
 *
 * So a worker job (NetworkDeviceMonitor:CheckStalePolls) looks for devices
 * whose last poll is older than three of their polling intervals (at least
 * ten minutes), and evaluates each monitor on them as a poll that found the
 * device unreachable, saying why no poll came - once per stale spell
 * (NetworkDeviceStalePollReports). The next real poll evaluates the monitor
 * again, and a reachable device resolves what this opened.
 *
 * A device whose polling someone turned off is left alone: the setting
 * pauses polling on purpose (a device watched by its traps alone, or one
 * under work), and nobody asking a device is not the device being down.
 *
 * NOR IS A PROBE THAT IS BEHIND A DEVICE THAT IS DOWN. A probe that cannot
 * keep up with its devices polls the longest-waiting one first
 * (NetworkDeviceService.claimDevicesForPolling) and the rest wait their
 * turn: a device on a five-minute interval behind a probe twenty minutes
 * behind goes twenty-five minutes without a poll, and answers it when it
 * comes. It used to be evaluated as unreachable at fifteen: one large
 * installation's devices, answering ping from every probe replica, opened
 * "is offline" incidents and paged on-call 32 times a month, each resolved
 * by the next poll. So while the device's probe is connected and behind on
 * its network device polls (Probe:UpdateBehind, Types/Probe/ProbeBehind),
 * the device may go as much longer without a poll as the probe is behind,
 * plus PROBE_BACKLOG_ALLOWANCE_IN_MINUTES: it waits in the probe's queue
 * (StalePollState.WaitingForProbe), its monitors keep the status of their
 * last poll, and the poll that reaches it evaluates them - a device that
 * is down opens its incident then. The probe's owners are told once that
 * it is holding its devices' monitors back (NetworkDeviceProbeBehindNotice).
 *
 * The backlog explains a wait of its own length and no more. A device that
 * has gone longer than that - a probe six minutes behind and a device
 * unpolled for an hour, a poll that keeps getting lost - is not waiting in
 * the queue, and its monitors say it is unreachable, and that the backlog
 * does not explain why. A probe that is disconnected is not behind: its
 * devices are evaluated as unreachable after their own window, as before.
 */

// What this reads of a device.
export interface StalePollDevice {
  lastPolledAt?: Date | undefined;
  pollingIntervalInMinutes?: number | undefined;
  isPollingEnabled?: boolean | undefined;
  probeId?: ObjectID | undefined;
  hostname?: string | undefined;
  monitoringMethod?: string | undefined;
  createdAt?: Date | undefined;
}

/*
 * What this reads of the device's assigned probe: whether it is
 * disconnected (#11880), or connected and behind on its network device
 * polls (#12026) - and how far behind, which is how much longer its
 * devices may wait (getProbeBacklogInMinutes). Optional everywhere for
 * backward compatibility.
 */
export interface StalePollProbe {
  name?: string | undefined;
  connectionStatus?: ProbeConnectionStatus | undefined;
  lastAlive?: Date | undefined;
  devicePollsLateSince?: Date | undefined;
  devicePollsLastLateAt?: Date | undefined;
  devicePollsLastLateDueAt?: Date | undefined;
}

// How a device's polls stand, as its monitors see them (getStalePoll).
export enum StalePollState {
  // Polled in time, or not polled by design: its polls evaluate its monitors.
  OnTime = "OnTime",
  /*
   * Past its own window, but within how far behind its connected probe is:
   * it waits in the probe's queue, and its monitors wait for the poll.
   */
  WaitingForProbe = "WaitingForProbe",
  // No poll in time: its monitors are evaluated as unreachable, saying why.
  Stale = "Stale",
}

export interface StalePoll {
  state: StalePollState;
  // Why no poll came in time; set when Stale.
  reason?: string | undefined;
  /*
   * How long the device may go without a poll, in minutes: its own window
   * (getStaleAfterInMinutes), plus its probe's backlog when that is known
   * (getProbeBacklogInMinutes). What its silence is measured against.
   */
  staleAfterInMinutes: number;
}

/*
 * Shared with DeviceReachabilityUtil so the Devices page "Stale" qualifier
 * and the stale-poll monitor sweep always agree on when polls have stopped.
 */
export const DEFAULT_POLLING_INTERVAL_IN_MINUTES: number =
  DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES;
export const MISSED_POLLS_BEFORE_STALE: number = DEVICE_MISSED_POLL_ALLOWANCE;
export const MIN_STALE_AFTER_IN_MINUTES: number =
  DEVICE_MIN_STALE_WINDOW_IN_MINUTES;

/*
 * Minutes a device may wait on top of how far behind its probe is. How far
 * behind is read once a minute (Probe:UpdateBehind) and the stale check
 * runs every five, so a device that came due just after a reading, or
 * while a reading was late, still waits in the probe's queue when the
 * check looks.
 */
export const PROBE_BACKLOG_ALLOWANCE_IN_MINUTES: number = 5;

// How far behind a probe is, in the reason's words: "6 minutes", "2 hours".
const BEHIND_BY_WORDS: Record<
  ProbeBehindByUnit,
  { one: string; other: string }
> = {
  minute: { one: "minute", other: "minutes" },
  hour: { one: "hour", other: "hours" },
  day: { one: "day", other: "days" },
};

export default class NetworkDeviceStalePoll {
  // How long a device may go without a poll before its monitors say so.
  public static getStaleAfterInMinutes(
    pollingIntervalInMinutes: number | undefined,
  ): number {
    return DeviceReachabilityUtil.getStaleWindowInMinutes(
      pollingIntervalInMinutes,
    );
  }

  /*
   * How many more minutes than their own window the devices of a probe may
   * go without a poll because the probe is behind on its network device
   * polls: how far behind it is (ProbeBehindUtil.getDevicePollsBehindByMs,
   * what its Status says), rounded up, plus
   * PROBE_BACKLOG_ALLOWANCE_IN_MINUTES. Null when the probe's backlog
   * explains nothing: no probe read, not connected - Disconnected says
   * more - not behind, or behind with no due time kept yet to say how far.
   */
  public static getProbeBacklogInMinutes(
    probe: StalePollProbe | null | undefined,
  ): number | null {
    if (!probe || probe.connectionStatus !== ProbeConnectionStatus.Connected) {
      return null;
    }

    const behindByMs: number | null =
      ProbeBehindUtil.getDevicePollsBehindByMs(probe);

    if (behindByMs === null) {
      return null;
    }

    return Math.ceil(behindByMs / 60_000) + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES;
  }

  /*
   * How the device's polls stand. OnTime while it is polled in time - or
   * when it is not polled by design: a monitor-backed device's reachability
   * is its bound monitor's (monitoringMethod "Monitor"), and nothing walks
   * it; a device with polling turned off is paused on purpose. A device
   * that was never polled is measured from when the monitor (or the
   * device, whichever is newer) was made.
   *
   * Past its own window, a device its probe can poll - it has a probe and
   * an address - waits as long as its probe's backlog explains
   * (WaitingForProbe); past that, or with no backlog to wait on, it is
   * Stale, with the reason its monitors say.
   */
  public static getStalePoll(data: {
    device: StalePollDevice | null;
    probe?: StalePollProbe | null | undefined;
    monitorCreatedAt?: Date | undefined;
    now: Date;
  }): StalePoll {
    if (!data.device) {
      return {
        state: StalePollState.Stale,
        reason:
          "The network device this monitor watches no longer exists, so nothing polls it.",
        staleAfterInMinutes:
          NetworkDeviceStalePoll.getStaleAfterInMinutes(undefined),
      };
    }

    const device: StalePollDevice = data.device;
    const ownStaleAfterInMinutes: number =
      NetworkDeviceStalePoll.getStaleAfterInMinutes(
        device.pollingIntervalInMinutes,
      );
    const onTime: StalePoll = {
      state: StalePollState.OnTime,
      staleAfterInMinutes: ownStaleAfterInMinutes,
    };

    if (
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
        device.monitoringMethod,
      ) ||
      device.isPollingEnabled === false
    ) {
      return onTime;
    }

    const since: Date | undefined =
      device.lastPolledAt ||
      NetworkDeviceStalePoll.latest(device.createdAt, data.monitorCreatedAt);

    if (!since) {
      return onTime;
    }

    const minutesSince: number = Math.floor(
      (data.now.getTime() - since.getTime()) / 60_000,
    );

    if (minutesSince < ownStaleAfterInMinutes) {
      return onTime;
    }

    // Only a device its probe can poll waits in the probe's queue.
    const backlogInMinutes: number | null = NetworkDeviceStalePoll.canProbePoll(
      device,
    )
      ? NetworkDeviceStalePoll.getProbeBacklogInMinutes(data.probe)
      : null;

    const staleAfterInMinutes: number =
      ownStaleAfterInMinutes + (backlogInMinutes ?? 0);

    if (backlogInMinutes !== null && minutesSince < staleAfterInMinutes) {
      return {
        state: StalePollState.WaitingForProbe,
        staleAfterInMinutes: staleAfterInMinutes,
      };
    }

    const what: string = device.lastPolledAt
      ? `No poll of this device has arrived for ${minutesSince} minutes (the last one ran at ${OneUptimeDate.toString(device.lastPolledAt)}).`
      : `This device has not been polled in the ${minutesSince} minutes since it was set up.`;

    const why: string =
      backlogInMinutes !== null && data.probe
        ? NetworkDeviceStalePoll.getBacklogDoesNotExplain(data.probe)
        : NetworkDeviceStalePoll.getWhy(device, data.probe);

    return {
      state: StalePollState.Stale,
      reason: `${what} ${why}`,
      staleAfterInMinutes: staleAfterInMinutes,
    };
  }

  /*
   * Why no poll of the device has come in time, or undefined while it is
   * polled in time (getStalePoll) - or waits in its probe's queue.
   */
  public static getStaleReason(data: {
    device: StalePollDevice | null;
    probe?: StalePollProbe | null | undefined;
    monitorCreatedAt?: Date | undefined;
    now: Date;
  }): string | undefined {
    const stalePoll: StalePoll = NetworkDeviceStalePoll.getStalePoll(data);

    return stalePoll.state === StalePollState.Stale
      ? stalePoll.reason
      : undefined;
  }

  /*
   * Whether evaluating a step as "unreachable" can say anything: it has a
   * criteria that matches a device that is not reachable (Device Is Online
   * is False). A step judged on walk data alone would match nothing on a
   * poll that has none, and fall to its default status - which is Online.
   */
  public static canSayUnreachable(monitorStep: MonitorStep): boolean {
    const criteria: Array<MonitorCriteriaInstance> =
      monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    return criteria.some((instance: MonitorCriteriaInstance): boolean => {
      return (instance.data?.filters || []).some(
        (filter: CriteriaFilter): boolean => {
          return (
            (filter.checkOn === CheckOn.SnmpIsOnline ||
              /*
               * "No answer to ping is Offline" (issue #11071): a device
               * no poll reaches answers no ping either.
               */
              filter.checkOn === CheckOn.IcmpIsReachable) &&
            filter.filterType === FilterType.False
          );
        },
      );
    });
  }

  public static getWhy(
    device: StalePollDevice,
    probe?: StalePollProbe | null | undefined,
  ): string {
    if (!device.probeId) {
      return "No probe is assigned to poll it.";
    }

    if (!(device.hostname || "").trim()) {
      return "It has no hostname or IP address to poll.";
    }

    if (
      probe &&
      probe.connectionStatus === ProbeConnectionStatus.Disconnected
    ) {
      const sinceText: string = probe.lastAlive
        ? `last checked in at ${OneUptimeDate.toString(probe.lastAlive)}`
        : "it has not checked in yet";

      return `${NetworkDeviceStalePoll.getProbeName(probe)} is disconnected (${sinceText}). Check that the probe is running and able to reach OneUptime.`;
    }

    if (
      probe &&
      probe.connectionStatus === ProbeConnectionStatus.Connected &&
      probe.devicePollsLateSince
    ) {
      const dueDetail: string = probe.devicePollsLastLateDueAt
        ? `, oldest waiting poll due at ${OneUptimeDate.toString(probe.devicePollsLastLateDueAt)}`
        : "";

      return `${NetworkDeviceStalePoll.getProbeName(probe)} is connected but falling behind on its network device polls (since ${OneUptimeDate.toString(probe.devicePollsLateSince)}${dueDetail}). Raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY or add probe replicas to catch up.`;
    }

    return "Its probe may be down or disconnected, or unable to poll all of its devices on time.";
  }

  /*
   * How far behind a probe is, in words: "6 minutes", "11 hours", "2 days"
   * (ProbeBehindUtil.getBehindByAmount, as the probe lists say it).
   */
  public static describeBehindBy(behindByMs: number): string {
    const behindBy: ProbeBehindBy =
      ProbeBehindUtil.getBehindByAmount(behindByMs);
    const words: { one: string; other: string } =
      BEHIND_BY_WORDS[behindBy.unit];

    return `${behindBy.count} ${behindBy.count === 1 ? words.one : words.other}`;
  }

  /*
   * Why, when the device's probe is behind by less than its wait: the
   * backlog is not what kept the poll away.
   */
  private static getBacklogDoesNotExplain(probe: StalePollProbe): string {
    const behindByMs: number | null =
      ProbeBehindUtil.getDevicePollsBehindByMs(probe);
    const behindSince: Date | null =
      ProbeBehindUtil.getDevicePollsBehindSince(probe);
    const howFar: string =
      behindByMs === null
        ? "behind"
        : `${NetworkDeviceStalePoll.describeBehindBy(behindByMs)} behind`;
    const sinceText: string = behindSince
      ? ` (since ${OneUptimeDate.toString(behindSince)})`
      : "";

    return `${NetworkDeviceStalePoll.getProbeName(probe)} is connected and ${howFar} on its network device polls${sinceText}, which does not explain a wait this long. Check that the probe can poll this device and that its polls reach OneUptime.`;
  }

  private static getProbeName(probe: StalePollProbe): string {
    return probe.name?.trim()
      ? `Assigned probe "${probe.name.trim()}"`
      : "Its assigned probe";
  }

  // Whether a probe can poll the device at all: it has one, and an address.
  private static canProbePoll(device: StalePollDevice): boolean {
    return Boolean(device.probeId) && Boolean((device.hostname || "").trim());
  }

  private static latest(
    a: Date | undefined,
    b: Date | undefined,
  ): Date | undefined {
    if (!a) {
      return b;
    }

    if (!b) {
      return a;
    }

    return a.getTime() >= b.getTime() ? a : b;
  }
}
