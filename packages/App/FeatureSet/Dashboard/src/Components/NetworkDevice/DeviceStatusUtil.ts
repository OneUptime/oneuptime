import DeviceReachabilityUtil, {
  DEVICE_MISSED_POLL_ALLOWANCE,
  DEVICE_MIN_STALE_WINDOW_IN_MINUTES,
  DeviceReachabilityInput,
  DeviceReachabilityResult,
  NetworkDeviceReachability,
} from "Common/Utils/NetworkDevice/DeviceReachabilityUtil";
import { NetworkDeviceMonitoringMethodUtil } from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import MonitorNotCheckedReason from "Common/Types/Monitor/MonitorNotCheckedReason";
import { ProbeConnectionStatus } from "Common/Models/DatabaseModels/Probe";
import ProbeBehindUtil, {
  ProbeBehindBy,
  ProbeBehindByUnit,
} from "Common/Types/Probe/ProbeBehind";
import { PluralTemplate } from "Common/Types/Translator";
import NetworkDeviceStalePoll, {
  StalePoll,
  StalePollState,
} from "Common/Types/Monitor/NetworkDeviceStalePoll";
import { getBoundMonitorNotCheckedReason } from "Common/Utils/NetworkDevice/BoundMonitorNotChecked";
import {
  translatePlural,
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The dashboard's view of Common/Utils/NetworkDevice/DeviceReachabilityUtil,
 * which is the single rule the device list, the device Overview hero, the
 * topology graph, the network map and the site rollup all decide up/down by.
 *
 * A device is Up when its LAST POLL SUCCEEDED — not when that poll was
 * recent. The two are different questions, and answering the second one
 * meant a fleet whose real poll cadence exceeded the old fixed 15-minute
 * window (a probe hands out a bounded number of devices per cycle, so
 * cadence is a function of fleet size) showed healthy devices as Down while
 * their own Interfaces tab, written by the same successful walk, showed
 * them Up.
 *
 * A poll is a ping, plus an SNMP walk when the device has credentials, and
 * the device is Up when either answers. The walk's own outcome is a
 * separate column (`isSnmpReachable`) that never moves the verdict: it is
 * what the "SNMP failing" qualifier below reads.
 *
 * ...unless nothing polls the device at all. A monitor-backed device is
 * judged by the Monitor bound to it, and this door is where the nested
 * `currentMonitorStatus` relation the API returns is turned into the flag
 * the shared rule reads.
 */

export {
  DEVICE_MISSED_POLL_ALLOWANCE,
  DEVICE_MIN_STALE_WINDOW_IN_MINUTES,
  NetworkDeviceReachability as NetworkDeviceStatus,
};
export type { DeviceReachabilityInput, DeviceReachabilityResult };

/*
 * The columns every caller of this util has to select. Exported so a page
 * cannot add a status pill and forget one of them — a missing `isReachable`
 * leaves every polled device on "Pending", a missing `monitoringMethod` /
 * `currentMonitorStatus` every monitor-backed one, whatever its monitor says
 * (OneUptime/oneuptime#3392), and a missing `isSnmpReachable` / `probeId` /
 * `isPollingEnabled` / `walkInterfaces` silently drops the words that say
 * WHY a device reads the way it does.
 */
export const DEVICE_STATUS_SELECT: {
  isReachable: boolean;
  lastPolledAt: boolean;
  lastSeenAt: boolean;
  pollingIntervalInMinutes: boolean;
  monitoringMethod: boolean;
  isSnmpReachable: boolean;
  lastSnmpSeenAt: boolean;
  probeId: boolean;
  isPollingEnabled: boolean;
  walkInterfaces: boolean;
  currentMonitorStatus: {
    name: boolean;
    color: boolean;
    isOfflineState: boolean;
  };
} = {
  isReachable: true,
  lastPolledAt: true,
  lastSeenAt: true,
  pollingIntervalInMinutes: true,
  monitoringMethod: true,
  /*
   * The walk's own outcome and its last success, for the "SNMP failing"
   * qualifier and the hero's SNMP line — never for the verdict.
   */
  isSnmpReachable: true,
  lastSnmpSeenAt: true,
  /*
   * Whether anything polls the device, for the "Polling off" and "No probe"
   * qualifiers: Pending for as long as that stays true.
   */
  probeId: true,
  isPollingEnabled: true,
  // Whether its walks read its ports, for what stands in place of the counts.
  walkInterfaces: true,
  /*
   * `name` and `color` so a surface can render the operator's own status
   * word ("Operational", "Degraded") instead of flattening it to Up/Down;
   * `isOfflineState` because that is the end of the ladder the rule reads.
   */
  currentMonitorStatus: {
    name: true,
    color: true,
    isOfflineState: true,
  },
};

/*
 * A NetworkDevice row as the API returns it: the monitor's verdict arrives
 * as the nested `currentMonitorStatus` relation, while the shared rule takes
 * the one flag it reads. Accepting both spellings is what lets every page go
 * on passing the model straight through.
 */
export interface DeviceStatusRow extends DeviceReachabilityInput {
  currentMonitorStatus?:
    | {
        isOfflineState?: boolean | null | undefined;
      }
    | null
    | undefined;
}

function toReachabilityInput(device: DeviceStatusRow): DeviceReachabilityInput {
  if (device.monitorStatusIsOffline !== undefined) {
    return device;
  }

  return {
    ...device,
    /*
     * No stamped status stays `undefined` rather than becoming `false` — the
     * rule reads that as "no monitor has reported yet" (Pending), and
     * defaulting it to "not offline" would paint an unbound device green.
     */
    monitorStatusIsOffline: device.currentMonitorStatus
      ? Boolean(device.currentMonitorStatus.isOfflineState)
      : undefined,
  };
}

export default class DeviceStatusUtil {
  public static getStatus(device: DeviceStatusRow): NetworkDeviceReachability {
    return DeviceReachabilityUtil.getStatus(toReachabilityInput(device));
  }

  public static getReachability(
    device: DeviceStatusRow,
  ): DeviceReachabilityResult {
    return DeviceReachabilityUtil.getReachability(toReachabilityInput(device));
  }

  public static getStaleWindowInMinutes(
    pollingIntervalInMinutes?: number | null | undefined,
  ): number {
    return DeviceReachabilityUtil.getStaleWindowInMinutes(
      pollingIntervalInMinutes,
    );
  }
}

/*
 * The tooltips behind a probe-polled device's verdict, worded once so the
 * list, the site's Devices tab and the Overview hero cannot drift. "The last
 * SNMP poll" is gone from all three on purpose: a device with no credentials
 * is pinged and never walked, and telling its operator that an SNMP poll
 * reached it sends them looking for interfaces it never collected.
 */
export const PROBE_POLLED_UP_TOOLTIP: string = translationKey(
  "The last poll reached this device (ping or SNMP).",
);

export const PROBE_POLLED_DOWN_TOOLTIP: string = translationKey(
  "The last poll could not reach this device — neither ping nor SNMP answered.",
);

export const NEVER_POLLED_PENDING_TOOLTIP: string = translationKey(
  "No poll has said yet whether this device is up. If that does not change, check that its probe is online and can send pings.",
);

/**
 * The amber "Stale" pill's tooltip. Staleness annotates the verdict rather
 * than replacing it — see DeviceReachabilityUtil — so the sentence says
 * what it is: nobody has asked lately, or could not, check the probe, not the
 * device.
 */
export function getStaleTooltip(staleWindowInMinutes: number): string {
  return translateTemplate(
    "No poll in the last {{minutes}} minutes has said whether this device is up, so this verdict may be out of date. Check that its probe is online, can send pings and keeps up with its fleet.",
    { minutes: staleWindowInMinutes },
  );
}

/*
 * A DEVICE WAITING ITS TURN ON A PROBE THAT IS BEHIND (#12619).
 *
 * Since #12606, a device whose probe is connected and behind on its network
 * device polls may go as much longer without a poll as the probe is behind
 * (plus five minutes) before its monitors say it is unreachable: it waits in
 * the probe's queue, and its monitors keep the status of their last poll
 * (NetworkDeviceStalePoll, StalePollState.WaitingForProbe). The Stale pill
 * beside such a device is right - nothing has polled it lately - but its
 * tooltip sent people to check that the probe is online and keeping up,
 * when the page can say which probe, how far behind it is, and that the
 * device's monitors are waiting with it. It says that now, decided by the
 * rule the stale check itself runs, so the page and the monitors cannot
 * disagree about which devices wait.
 */

/*
 * What the pages that draw the Stale pill read for it, beside
 * DEVICE_STATUS_SELECT: the device's address (a device with none is in no
 * probe's queue) and its probe's name, connection, and how far behind it is
 * on its network device polls (Types/Probe/ProbeBehind). Every reader of a
 * device may read these (Probe's PROBE_PICKER_READERS).
 */
export const DEVICE_PROBE_WAIT_SELECT: {
  hostname: boolean;
  probe: {
    name: boolean;
    connectionStatus: boolean;
    devicePollsLateSince: boolean;
    devicePollsLastLateAt: boolean;
    devicePollsLastLateDueAt: boolean;
  };
} = {
  hostname: true,
  probe: {
    name: true,
    connectionStatus: true,
    devicePollsLateSince: true,
    devicePollsLastLateAt: true,
    devicePollsLastLateDueAt: true,
  },
};

// A device's probe, as DEVICE_PROBE_WAIT_SELECT reads it.
export interface DeviceWaitProbeRow {
  name?: string | null | undefined;
  connectionStatus?: ProbeConnectionStatus | string | null | undefined;
  devicePollsLateSince?: Date | string | null | undefined;
  devicePollsLastLateAt?: Date | string | null | undefined;
  devicePollsLastLateDueAt?: Date | string | null | undefined;
}

// A device, as the pages that draw the Stale pill read it.
export interface DeviceProbeWaitRow extends DeviceStatusRow {
  probeId?: ObjectID | string | null | undefined;
  isPollingEnabled?: boolean | null | undefined;
  hostname?: string | null | undefined;
  probe?: DeviceWaitProbeRow | null | undefined;
}

// A device waiting its turn: on which probe, and how far behind that is.
export interface DeviceProbeWait {
  // The probe's name, as written.
  probeName: string;
  // How far behind the probe is on its network device polls.
  behindBy: ProbeBehindBy;
}

/*
 * The Stale pill's tooltip for a device waiting its turn, by how far behind
 * its probe is: in minutes, hours or days, as the probe lists say it
 * (PROBE_BEHIND_BY). {{probe}}: the probe's name, as written.
 */
export const STALE_WAITING_FOR_PROBE_TOOLTIP: Record<
  ProbeBehindByUnit,
  PluralTemplate
> = {
  minute: {
    one: "Its probe, {{probe}}, is {{count}} minute behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
    other:
      "Its probe, {{probe}}, is {{count}} minutes behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
  },
  hour: {
    one: "Its probe, {{probe}}, is {{count}} hour behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
    other:
      "Its probe, {{probe}}, is {{count}} hours behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
  },
  day: {
    one: "Its probe, {{probe}}, is {{count}} day behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
    other:
      "Its probe, {{probe}}, is {{count}} days behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
  },
};

// A Date, from the Date or the ISO string a row carries after a fetch.
function toDate(value: Date | string | null | undefined): Date | undefined {
  if (value === null || value === undefined || value === "") {
    return undefined;
  }

  const date: Date = OneUptimeDate.fromString(value);

  return Number.isNaN(date.getTime()) ? undefined : date;
}

/**
 * Whether the device waits its turn on a probe that is behind - the stale
 * check's own rule (NetworkDeviceStalePoll.getStalePoll) - and on which
 * probe, how far behind; null when it does not, or the page did not read
 * its probe's name.
 */
export function getDeviceProbeWait(
  device: DeviceProbeWaitRow,
  now: Date = OneUptimeDate.getCurrentDate(),
): DeviceProbeWait | null {
  const probe: DeviceWaitProbeRow | null | undefined = device.probe;
  const probeName: string = (probe?.name || "").trim();

  if (!probe || !probeName) {
    return null;
  }

  const stalePoll: StalePoll = NetworkDeviceStalePoll.getStalePoll({
    device: {
      lastPolledAt: toDate(device.lastPolledAt),
      pollingIntervalInMinutes: device.pollingIntervalInMinutes ?? undefined,
      isPollingEnabled: device.isPollingEnabled ?? undefined,
      probeId: device.probeId
        ? new ObjectID(device.probeId.toString())
        : undefined,
      hostname: device.hostname ?? undefined,
      monitoringMethod: device.monitoringMethod ?? undefined,
    },
    probe: {
      name: probeName,
      connectionStatus:
        (probe.connectionStatus as ProbeConnectionStatus | null) ?? undefined,
      devicePollsLateSince: toDate(probe.devicePollsLateSince),
      devicePollsLastLateAt: toDate(probe.devicePollsLastLateAt),
      devicePollsLastLateDueAt: toDate(probe.devicePollsLastLateDueAt),
    },
    now: now,
  });

  if (stalePoll.state !== StalePollState.WaitingForProbe) {
    return null;
  }

  const behindByMs: number | null =
    ProbeBehindUtil.getDevicePollsBehindByMs(probe);

  if (behindByMs === null) {
    return null;
  }

  return {
    probeName: probeName,
    behindBy: ProbeBehindUtil.getBehindByAmount(behindByMs),
  };
}

/**
 * The Stale pill's tooltip: for a device waiting its turn on a probe that is
 * behind, which probe, how far behind, and that its monitors wait with it
 * (getDeviceProbeWait); otherwise that nothing has polled it lately
 * (getStaleTooltip).
 */
export function getStaleQualifierTooltip(
  device: DeviceProbeWaitRow,
  staleWindowInMinutes: number,
  now?: Date,
): string {
  const wait: DeviceProbeWait | null = getDeviceProbeWait(device, now);

  if (!wait) {
    return getStaleTooltip(staleWindowInMinutes);
  }

  return translatePlural(
    STALE_WAITING_FOR_PROBE_TOOLTIP[wait.behindBy.unit],
    wait.behindBy.count,
    { probe: wait.probeName },
  );
}

/*
 * The QUALIFIERS.
 *
 * The tiles above the list and the Status chip partition the fleet into
 * exactly Up / Down / Pending, so none of these is a fourth verdict — a
 * fourth word would make "Status is Pending" return rows whose pill says
 * something else. Each is a second pill beside the verdict, the same shape
 * as the amber "Stale" pill: it qualifies the answer and says what to do
 * about it. There is one per way a verdict can be right and still not be
 * the whole story:
 *
 *   "No monitor"   — monitor-backed, nothing bound. Pending, and it will
 *                    stay Pending until somebody binds a monitor.
 *   "Polling off" / "No probe"
 *                  — probe-polled, and nobody polls it: its polling is
 *                    turned off, or no probe is assigned. Pending: the
 *                    server takes its last verdict away, so its site rolls
 *                    up without it (issue #20642), until a probe polls it
 *                    again.
 *   "SNMP failing" — probe-polled and Up, because ping answers, but the
 *                    SNMP walk is failing. The device is reachable; its
 *                    interfaces, inventory and health OIDs are not being
 *                    refreshed, which is almost always credentials.
 *   "Monitoring off" / "Monitor archived"
 *                  — monitor-backed, and the bound monitor is not checked.
 *                    Pending: a monitor nothing checks gives no verdict, so
 *                    the device takes none from it and its site rolls up
 *                    without it (issue #6965, see
 *                    NetworkDeviceService.refreshStampedMonitorStatus). It
 *                    stays Pending until the monitor is turned on again or
 *                    unarchived.
 *
 * Every surface that prints a device status reads these, so the list, the
 * site's Devices tab and the device Overview hero use one word and one
 * sentence per case.
 */

/** The two columns the "No monitor" qualifier is decided from. */
export interface DeviceBindingRow {
  monitoringMethod?: string | null | undefined;
  monitorId?: ObjectID | string | null | undefined;
}

/** The three columns the "Polling off" and "No probe" qualifiers are decided from. */
export interface DevicePollingRow {
  monitoringMethod?: string | null | undefined;
  probeId?: ObjectID | string | null | undefined;
  isPollingEnabled?: boolean | null | undefined;
}

export const NO_MONITOR_QUALIFIER: { text: string; tooltip: string } = {
  text: "No monitor",
  tooltip:
    "Nothing reports this device's health: it is monitor-backed and no monitor is bound to it. Open the device and use Create Ping Monitor, or bind an existing monitor under its Settings.",
};

// What every surface draws for a device that nothing checks.
export interface NotCheckedQualifier {
  // The gray pill's words.
  text: string;
  // The pill's tooltip: why, and what to do about it.
  tooltip: string;
  // The Pending verdict's tooltip, and the Network Map node's tooltip line.
  pendingTooltip: string;
}

export const POLLING_OFF_QUALIFIER: NotCheckedQualifier = {
  text: "Polling off",
  tooltip:
    "Polling is turned off for this device, so nothing checks it: the device has no status, and its site leaves it out. Turn on Polling Enabled under its Settings to have it checked again.",
  pendingTooltip: translationKey(
    "Nothing checks this device — its polling is turned off.",
  ),
};

export const NO_PROBE_QUALIFIER: NotCheckedQualifier = {
  text: "No probe",
  tooltip:
    "Assign a probe that can reach this device to have it pinged. Nothing polls it until then.",
  pendingTooltip: translationKey(
    "Nothing checks this device — no probe is assigned to it.",
  ),
};

export const SNMP_FAILING_QUALIFIER: { text: string; tooltip: string } = {
  text: "SNMP failing",
  tooltip:
    "The device answers ping but its SNMP walk is failing — check its credentials or that SNMP is enabled on the device. Interfaces, inventory and health OIDs are not being refreshed until it succeeds.",
};

/*
 * The bound monitor's two switches, which the "Monitoring off" and "Monitor
 * archived" qualifiers are decided from. Not part of DEVICE_STATUS_SELECT:
 * the rule does not read them - the server leaves the stamp empty for a
 * monitor that is not checked - and DeviceStatusUtil.test.ts holds that set
 * whole. A surface that prints the qualifiers spreads this after monitorId.
 */
export const DEVICE_BOUND_MONITOR_SELECT: {
  monitor: {
    disableActiveMonitoring: boolean;
    isArchived: boolean;
  };
} = {
  monitor: {
    disableActiveMonitoring: true,
    isArchived: true,
  },
};

/** The columns the "Monitoring off" and "Monitor archived" qualifiers are decided from. */
export interface DeviceBoundMonitorRow extends DeviceBindingRow {
  monitor?:
    | {
        disableActiveMonitoring?: boolean | null | undefined;
        isArchived?: boolean | null | undefined;
      }
    | null
    | undefined;
}

export const MONITORING_OFF_QUALIFIER: NotCheckedQualifier = {
  text: "Monitoring off",
  tooltip:
    "Monitoring is turned off for the monitor bound to this device, so nothing checks it: the device has no status, and its site leaves it out. Turn monitoring back on for the monitor to have it report again.",
  pendingTooltip: translationKey(
    "Nothing checks this device — monitoring is turned off for the monitor bound to it.",
  ),
};

export const MONITOR_ARCHIVED_QUALIFIER: NotCheckedQualifier = {
  text: "Monitor archived",
  tooltip:
    "The monitor bound to this device is archived, so nothing checks it: the device has no status, and its site leaves it out. Unarchive the monitor, or bind another one under the device's Settings.",
  pendingTooltip: translationKey(
    "Nothing checks this device — the monitor bound to it is archived.",
  ),
};

/**
 * The qualifier for a reason nothing checks a bound monitor (archived, or
 * its monitoring turned off), or null for none. The Network Map's drawer and
 * node tooltip read it from the reason its device node carries
 * (NetworkTopologyNode.monitorNotChecked); a reason this Dashboard does not
 * know - from a newer server - is null, not a guess.
 */
export function getMonitorNotCheckedQualifier(
  reason: MonitorNotCheckedReason | string | null | undefined,
): NotCheckedQualifier | null {
  if (reason === MonitorNotCheckedReason.MonitorArchived) {
    return MONITOR_ARCHIVED_QUALIFIER;
  }

  if (reason === MonitorNotCheckedReason.MonitoringOff) {
    return MONITORING_OFF_QUALIFIER;
  }

  return null;
}

/**
 * The qualifier for a monitor-backed device whose bound monitor is not
 * checked - archived, or its monitoring turned off - or null when it is
 * checked, nothing is bound, or the device is probe-polled. Archived wins
 * when both are set: unarchiving is what puts the monitor back, and its
 * switch only matters after that.
 *
 * Read only from the bound monitor's own two columns
 * (DEVICE_BOUND_MONITOR_SELECT); a row read without them reads as checked,
 * as MonitoringOff.isMonitored reads a monitor read without them. The rule
 * is Common's getBoundMonitorNotCheckedReason, which the topology API reads
 * too, so the map and the device pages cannot disagree.
 */
export function getBoundMonitorNotCheckedQualifier(
  device: DeviceBoundMonitorRow,
): NotCheckedQualifier | null {
  return getMonitorNotCheckedQualifier(getBoundMonitorNotCheckedReason(device));
}

/*
 * What stands in place of the interface counts of a device that has none.
 * They are written by a successful SNMP walk that reads the ports and by
 * nothing else, so "0 / 0" would claim that the device has no working ports,
 * which is a different and wrong claim (#3447).
 */
export interface InterfacesNotCounted {
  // The words, or null for the empty value ("—").
  text: string | null;
  // Why there are none, and what to do about it.
  tooltip: string;
}

export const NO_SNMP_INTERFACES: InterfacesNotCounted = {
  text: "No SNMP",
  tooltip:
    "Add SNMP credentials for interfaces and inventory. This device is pinged only.",
};

export const INTERFACES_NOT_READ: InterfacesNotCounted = {
  text: "Not read",
  tooltip:
    "Walk Interfaces is turned off for this device, so nothing reads its ports. Turn it on under its Settings to have them counted.",
};

export const MONITOR_BACKED_INTERFACES: InterfacesNotCounted = {
  text: null,
  tooltip: translationKey(
    "Interface inventory comes from an SNMP walk, which does not run on a monitor-backed device.",
  ),
};

export const INTERFACES_NOT_COUNTED_YET: InterfacesNotCounted = {
  text: null,
  tooltip: translationKey(
    "The next successful SNMP walk counts this device's interfaces.",
  ),
};

/*
 * The Pending tooltips for the two ways a monitor-backed device can have no
 * verdict. Split so neither sentence has to hedge with "or".
 */
export const UNBOUND_MONITOR_BACKED_PENDING_TOOLTIP: string = translationKey(
  "Nothing reports this device's health yet — no monitor is bound to it.",
);

export const BOUND_MONITOR_PENDING_TOOLTIP: string = translationKey(
  "The monitor bound to this device has not reported a status yet.",
);

/**
 * True for a monitor-backed device with nothing bound — the one case the
 * "No monitor" qualifier is shown for. Read through the method parser, never
 * a raw compare: NULL means Probe, and a probe-polled device has no binding
 * to be missing.
 */
export function isUnboundMonitorBackedDevice(
  device: DeviceBindingRow,
): boolean {
  return (
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
      device.monitoringMethod,
    ) && !device.monitorId
  );
}

/**
 * Why nobody polls a probe-polled device: its polling is turned off, or no
 * probe is assigned to it. Null when a probe polls it, and for a
 * monitor-backed device, which has no probe BY DESIGN and is qualified by
 * its binding instead.
 *
 * Only an explicit `false` reads as "polling off": the column is
 * non-nullable with a default of true, so anything else is a row the page
 * did not select the column for, and a missing column must not turn into a
 * pill on every row.
 */
export function getNotPolledQualifier(
  device: DevicePollingRow,
): NotCheckedQualifier | null {
  if (
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(device.monitoringMethod)
  ) {
    return null;
  }

  if (device.isPollingEnabled === false) {
    return POLLING_OFF_QUALIFIER;
  }

  return device.probeId ? null : NO_PROBE_QUALIFIER;
}

/**
 * True for a probe-polled device that is Up while its last SNMP walk
 * failed — the one case the "SNMP failing" qualifier is shown for.
 *
 * "Up" is the shared rule's word, not a raw `isReachable` read, so the
 * qualifier can only ever sit beside a green pill: a device whose ping and
 * walk BOTH fail is Down, and a red pill with "SNMP failing" beside it would
 * send the operator to check credentials on a box that is off.
 */
export function isSnmpFailing(device: DeviceStatusRow): boolean {
  if (
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(device.monitoringMethod)
  ) {
    return false;
  }

  if (device.isSnmpReachable !== false) {
    return false;
  }

  return DeviceStatusUtil.getStatus(device) === NetworkDeviceReachability.Up;
}

/** The columns the interface counts are decided from. */
export interface DeviceInterfaceCountsRow extends DeviceStatusRow {
  interfacesUp?: number | null | undefined;
}

/**
 * What stands in place of a device's interface counts, or null when it has
 * them. A walk that failed keeps the counts of the last one that did not.
 */
export function getInterfacesNotCounted(
  device: DeviceInterfaceCountsRow,
): InterfacesNotCounted | null {
  if (
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(device.monitoringMethod)
  ) {
    return MONITOR_BACKED_INTERFACES;
  }

  const notPolled: NotCheckedQualifier | null = getNotPolledQualifier(device);

  if (notPolled) {
    return { text: null, tooltip: notPolled.pendingTooltip };
  }

  // No poll has reported it, so nothing says yet whether it is ever walked.
  if (typeof device.isReachable !== "boolean") {
    return INTERFACES_NOT_COUNTED_YET;
  }

  // Polled without a walk: it has no usable credentials.
  if (typeof device.isSnmpReachable !== "boolean") {
    return NO_SNMP_INTERFACES;
  }

  if (device.walkInterfaces === false) {
    return INTERFACES_NOT_READ;
  }

  // No walk has succeeded yet, or none since they are read again.
  return device.lastSnmpSeenAt && typeof device.interfacesUp === "number"
    ? null
    : INTERFACES_NOT_COUNTED_YET;
}
