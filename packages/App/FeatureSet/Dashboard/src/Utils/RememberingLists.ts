import PageMap from "./PageMap";
import RouteMap, { RouteUtil } from "./RouteMap";
import Route from "Common/Types/API/Route";
import Dictionary from "Common/Types/Dictionary";
import { WHOLE_LIST_QUERY } from "Common/UI/Utils/RememberedFilters";

/*
 * The lists that open with the filters their reader last set on them
 * (useRememberedFilters, #16266): the ones responders come back to all day.
 *
 * The menus, the shortcuts and the breadcrumbs open them so. A link that
 * says how many records there are, or which ones, opens the whole list
 * instead (getWholeListRoute): the 12 monitors of Your project, the monitors
 * an import has just made, the list an answer of Ask AI is about.
 */
export const LISTS_THAT_REMEMBER: ReadonlySet<PageMap> = new Set<PageMap>([
  PageMap.INCIDENTS,
  PageMap.UNRESOLVED_INCIDENTS,
  PageMap.INCIDENT_EPISODES,
  PageMap.UNRESOLVED_INCIDENT_EPISODES,
  PageMap.ALERTS,
  PageMap.UNRESOLVED_ALERTS,
  PageMap.ALERT_EPISODES,
  PageMap.UNRESOLVED_ALERT_EPISODES,
  PageMap.MONITORS,
  PageMap.MONITORS_INOPERATIONAL,
  PageMap.MONITORS_DISABLED,
  PageMap.MONITORS_PROBE_DISCONNECTED,
  PageMap.MONITORS_PROBE_DISABLED,
  PageMap.ON_CALL_DUTY_POLICIES,
  PageMap.ON_CALL_DUTY_SCHEDULES,
  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES,
  // Every project's, which the bell opens on the view it counted.
  PageMap.ACTIVE_INCIDENTS,
  PageMap.ACTIVE_ALERTS,
  PageMap.ACTIVE_INCIDENT_EPISODES,
  PageMap.ACTIVE_ALERT_EPISODES,
]);

// What a link to the whole list says in its address: nothing where a list remembers none.
export const getWholeListQuery: (pageMap: PageMap) => Dictionary<string> = (
  pageMap: PageMap,
): Dictionary<string> => {
  return LISTS_THAT_REMEMBER.has(pageMap) ? { ...WHOLE_LIST_QUERY } : {};
};

// The whole list, in the current project.
export const getWholeListRoute: (pageMap: PageMap) => Route = (
  pageMap: PageMap,
): Route => {
  return RouteUtil.populateRouteParams(
    RouteMap[pageMap] as Route,
  ).addQueryParams(getWholeListQuery(pageMap));
};
