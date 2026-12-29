import Route from "Common/Types/API/Route";
import NotEqualOrNull from "Common/Types/BaseDatabase/NotEqualOrNull";
import ObjectID from "Common/Types/ObjectID";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { MONITOR_SITE_QUERY_PARAM } from "../Monitor/MonitorSiteField";

/*
 * THE MONITORS OF A NETWORK SITE (#22009): the words, the links and the
 * queries of a site's Monitors tab. React-free, so tests read them.
 *
 * A shop is more than its network: the server under the counter, the till and
 * the shop's website are watched by monitors of their own. Each is put at the
 * site here, on the monitor or from the Monitors list, and its status counts
 * toward the site's health beside the site's devices.
 */

export const SITE_MONITORS_TITLE: string = translationKey(
  "Monitors at this Site",
);

export const SITE_MONITORS_DESCRIPTION: string = translationKey(
  "Their status counts toward this site's health, beside its devices. The own monitor of a device here is not counted again: its device is.",
);

export const SITE_MONITORS_EMPTY: string = translationKey(
  "No monitors at this site yet. Add the ones that watch what is here, such as a server or a till, and they count toward its health.",
);

export const ADD_SITE_MONITORS_ACTION: string = translationKey("Add Monitors");

export const CREATE_SITE_MONITOR_ACTION: string =
  translationKey("Create Monitor");

export const ADD_SITE_MONITORS_TITLE: string = translationKey(
  "Add Monitors to Site",
);

export const ADD_SITE_MONITORS_DESCRIPTION: string = translationKey(
  "A monitor is at one site at a time: one that is at another site moves to this one.",
);

export const ADD_SITE_MONITORS_FIELD_TITLE: string = translationKey("Monitors");

export const ADD_SITE_MONITORS_PLACEHOLDER: string =
  translationKey("Select monitors");

export const NO_MONITOR_TO_ADD: string = translationKey(
  "There is no other monitor to add.",
);

const NONE_ADDED: string = translationKey(
  "Could not add the monitors: {{reason}}",
);

const SOME_ADDED: string = translationKey(
  "Added {{added}} of {{total}} monitors. {{reason}}",
);

export const REMOVE_FROM_SITE_ACTION: string =
  translationKey("Remove from Site");

export const REMOVE_FROM_SITE_DESCRIPTION: string = translationKey(
  "{{monitorName}} stops counting toward this site's health, and goes on checking as before.",
);

// Create Monitor, with this site picked already.
export function getCreateMonitorAtSiteRoute(siteId: ObjectID): Route {
  const createRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.MONITOR_CREATE] as Route,
  );

  return new Route(
    `${createRoute.toString()}?${MONITOR_SITE_QUERY_PARAM}=${encodeURIComponent(
      siteId.toString(),
    )}`,
  );
}

/*
 * The monitors Add Monitors offers: every live one that is not at this site
 * already, those at another site and those at none. A type rather than an
 * interface, as a form field's query takes it as it is.
 */
export type MonitorsToAddQuery = {
  siteId: NotEqualOrNull<string>;
  isArchived: false;
};

export function getMonitorsToAddQuery(siteId: ObjectID): MonitorsToAddQuery {
  return {
    siteId: new NotEqualOrNull<string>(siteId.toString()),
    isArchived: false,
  };
}

// How adding the picked monitors went, each saved by itself.
export interface AddedMonitors {
  added: number;
  total: number;
  firstError: string | undefined;
}

// What to say of it in the dialog, or null when every monitor was added.
export function describeAddFailure(
  result: AddedMonitors,
  translator: Translator,
): string | null {
  if (result.firstError === undefined) {
    return null;
  }

  if (result.added === 0) {
    return translator.translateTemplate(NONE_ADDED, {
      reason: result.firstError,
    });
  }

  return translator.translateTemplate(SOME_ADDED, {
    added: translator.formatNumber(result.added),
    total: translator.formatNumber(result.total),
    reason: result.firstError,
  });
}
