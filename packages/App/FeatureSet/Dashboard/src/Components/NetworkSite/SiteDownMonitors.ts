import Route from "Common/Types/API/Route";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  MonitorGroupStatusRow,
  getMonitorGroupStatusItems,
  readOpenStatusEvents,
} from "../MonitorGroup/MonitorGroupStatusReason";
import { ResourceAttentionDialogRead } from "../ResourcePart/ResourceAttentionDialogProps";
import {
  SiteMonitorHealthResponse,
  UnhealthyMonitorView,
} from "./SiteHierarchyTypes";

/*
 * WHICH MONITORS AT A SITE ARE NOT OPERATIONAL, AND WHY (#22009).
 *
 * A shop whose server is down is red while its router answers, and nothing
 * among its devices says why. The Monitors tile of the site's hero says "1
 * offline", which opens the monitors that are not operational as a monitor
 * group's status does: each with its status, what set it - the criteria and
 * what it found, or the note of a person or an incident - since when, and
 * View, a step from the monitor. The site's Health lists them too, after the
 * devices that are down.
 *
 * React-free and route-free (the hero hands the routes in), so tests read it
 * as it is.
 */

export const SITE_DOWN_MONITORS_TITLE: string = translationKey(
  "Monitors Not Operational",
);

export const SITE_DOWN_MONITORS_DESCRIPTION: string = translationKey(
  "The monitors at this site that are not operational now, and what set their status.",
);

export const SITE_DOWN_MONITORS_EMPTY: string = translationKey(
  "Every monitor at this site is operational now.",
);

/*
 * The hero has read which monitors these are, for their count; what set the
 * status of each, and since when, is read when it is asked.
 */
export async function loadSiteDownMonitors(data: {
  health: SiteMonitorHealthResponse;
  translator: Translator;
  getMonitorRoute: (monitorId: string) => Route;
}): Promise<ResourceAttentionDialogRead> {
  const monitors: Array<MonitorGroupStatusRow> = data.health.notOperational.map(
    (monitor: UnhealthyMonitorView): MonitorGroupStatusRow => {
      return {
        monitorId: monitor.id,
        name: monitor.name,
        statusName: monitor.currentMonitorStatus.name,
        isOperationalState: monitor.currentMonitorStatus.isOperationalState,
        isOfflineState: monitor.currentMonitorStatus.isOfflineState,
        // The server names only those that the site's health counts.
        isMonitored: true,
      };
    },
  );

  return {
    items: getMonitorGroupStatusItems({
      monitors: monitors,
      events: await readOpenStatusEvents(
        monitors.map((monitor: MonitorGroupStatusRow): string => {
          return monitor.monitorId;
        }),
      ),
      translator: data.translator,
      getMonitorRoute: data.getMonitorRoute,
    }),
    isTruncated: data.health.isTruncated,
  };
}
