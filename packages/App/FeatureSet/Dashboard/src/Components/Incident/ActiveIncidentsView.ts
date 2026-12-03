import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { APP_API_URL } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";

/*
 * Active Incidents, across every project the person belongs to (#12604):
 * the incidents that are not resolved yet - what Active means on a
 * project's own Incidents page - with the ones nobody has acknowledged yet
 * one click away. The bell counts those, and opens them.
 *
 * Which states are not resolved yet differs from project to project (each
 * puts its own states in its own order), so the server works it out for
 * each project the list reads: the list and its counts are read from
 * routes of their own (IncidentAPI, ActiveIncidentsQuery).
 */
export enum ActiveIncidentsView {
  // Every incident that is not resolved yet.
  All = "all",
  // Those still in the state new incidents start in.
  NotAcknowledged = "not-acknowledged",
}

// The views, in the order the page offers them.
export const ACTIVE_INCIDENTS_VIEWS: ReadonlyArray<ActiveIncidentsView> = [
  ActiveIncidentsView.All,
  ActiveIncidentsView.NotAcknowledged,
];

// The address's parameter that holds the view: ?view=not-acknowledged.
export const ACTIVE_INCIDENTS_VIEW_PARAM: string = "view";

// What the address asks for. Anything else opens every active incident.
export const getActiveIncidentsView: (
  value: string | null | undefined,
) => ActiveIncidentsView = (
  value: string | null | undefined,
): ActiveIncidentsView => {
  return value === ActiveIncidentsView.NotAcknowledged
    ? ActiveIncidentsView.NotAcknowledged
    : ActiveIncidentsView.All;
};

// The page, opened on a view. All is the page's own, and needs no query.
export const getActiveIncidentsRoute: (view: ActiveIncidentsView) => Route = (
  view: ActiveIncidentsView,
): Route => {
  const route: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.ACTIVE_INCIDENTS] as Route,
  );

  if (view === ActiveIncidentsView.All) {
    return route;
  }

  return RouteUtil.addQuery(route, { [ACTIVE_INCIDENTS_VIEW_PARAM]: view });
};

// The list, read only from the incidents that are not resolved yet.
export const getActiveIncidentsListUrl: () => URL = (): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    "/incident/active/get-list",
  );
};

// How many there are, counted as the list is read.
export const getActiveIncidentsCountUrl: () => URL = (): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    "/incident/active/count",
  );
};

/*
 * All Projects, beside a project's own Active Incidents: the way to this
 * list from where someone already looks at what is not resolved. Offered
 * only to someone in more than one project - by the projects the server
 * last said they belong to - for whom it shows more than the project open.
 */
export const getAllProjectsCardButtons: () => Array<CardButtonSchema> =
  (): Array<CardButtonSchema> => {
    const projectCount: number =
      PermissionUtil.getGlobalPermissions()?.projectIds?.length || 0;

    if (projectCount < 2) {
      return [];
    }

    return [
      {
        title: "All Projects",
        tooltip: "Active incidents in every project you belong to",
        icon: IconProp.SquareStack,
        buttonStyle: ButtonStyleType.OUTLINE,
        onClick: () => {
          Navigation.navigate(getActiveIncidentsRoute(ActiveIncidentsView.All));
        },
      },
    ];
  };
