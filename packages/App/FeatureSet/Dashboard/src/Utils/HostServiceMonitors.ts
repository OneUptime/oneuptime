import { HostServiceKind } from "Common/Types/Monitor/HostServiceMonitors";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHICH MONITORS ALREADY WATCH A SERVICE ON A HOST (#10296): the words of a
 * Windows service's or a systemd unit's Monitors card.
 *
 * Which monitors those are is decided on the server (#12433), with the
 * matcher in Common/Utils/Monitor/HostServiceMonitorMatch, re-exported here
 * for the card and its tests; the card asks with HostServiceMonitorsApi.
 */

export type { HostServiceMonitorSubject } from "Common/Types/Monitor/HostServiceMonitors";
export { HOST_SERVICE_MONITOR_TYPES } from "Common/Types/Monitor/HostServiceMonitors";
export type {
  HostServiceMonitorDoubt,
  HostServiceMonitorMatch,
} from "Common/Utils/Monitor/HostServiceMonitorMatch";
export {
  HOST_SERVICE_MONITOR_SELECT,
  findMonitorsWatchingHostService,
} from "Common/Utils/Monitor/HostServiceMonitorMatch";

// The words of the service page's Monitors card.
export interface HostServiceMonitorsCopy {
  description: string;
  empty: string;
  readFailed: string;
  // A listed monitor the page cannot be sure of: {{labels}} are label names.
  doubtLabels: string;
  doubtExpression: string;
}

export const HOST_SERVICE_MONITORS_TITLE: string = translationKey("Monitors");

export const CREATE_MONITOR: string = translationKey("Create Monitor");

// What Create Monitor says while a monitor already watches the service.
export const CREATE_ANOTHER_MONITOR: string = translationKey(
  "Create Another Monitor",
);

export const HOST_SERVICE_MONITORS_COPY: Record<
  HostServiceKind,
  HostServiceMonitorsCopy
> = {
  [HostServiceKind.WindowsService]: {
    description: translationKey(
      "Monitors that watch this service and open an incident when it stops running.",
    ),
    empty: translationKey("No monitor watches this service yet."),
    readFailed: translationKey(
      "Couldn't read the monitors that watch this service.",
    ),
    doubtLabels: translationKey(
      "May not watch this service: its PromQL expression also filters by {{labels}}, which this page can't check.",
    ),
    doubtExpression: translationKey(
      "May not watch this service: its PromQL expression can leave some of the series it reads out, which this page can't check.",
    ),
  },
  [HostServiceKind.SystemdUnit]: {
    description: translationKey(
      "Monitors that watch this unit and open an incident when it stops being active.",
    ),
    empty: translationKey("No monitor watches this unit yet."),
    readFailed: translationKey(
      "Couldn't read the monitors that watch this unit.",
    ),
    doubtLabels: translationKey(
      "May not watch this unit: its PromQL expression also filters by {{labels}}, which this page can't check.",
    ),
    doubtExpression: translationKey(
      "May not watch this unit: its PromQL expression can leave some of the series it reads out, which this page can't check.",
    ),
  },
};
