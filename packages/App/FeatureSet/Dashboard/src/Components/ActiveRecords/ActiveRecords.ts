import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Query from "Common/Types/BaseDatabase/Query";
import { BellKind } from "Common/Types/Dashboard/DashboardHeaderCounts";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { APP_API_URL } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate from "Common/UI/Utils/PermissionGate";

/*
 * WHAT IS STILL OPEN, ACROSS EVERY PROJECT THE PERSON BELONGS TO (#12604).
 *
 * One page for each kind of record the bell counts: Active Incidents, Active
 * Alerts, and their episodes. Each lists what is not resolved yet - what
 * Active means on a project's own pages - and, a click away, what nobody has
 * acknowledged yet, and how much of that waits for the reader or for others
 * alone (#16262). A line of the bell opens the view that lists exactly what
 * it counted.
 *
 * Which states are not resolved yet differs from project to project (each
 * puts its own states in its own order), and so do the reader's teams and
 * the on-call policies they are on duty for: the server works them out for
 * each project the list reads, so the lists and their counts are read from
 * routes of their own (rust/crates/ou-domain-incidents, active_records.rs).
 */
export enum ActiveRecordsView {
  // Every record that is not resolved yet.
  All = "all",
  // Those still in the state new ones start in.
  NotAcknowledged = "not-acknowledged",
  /*
   * Of those, what the reader or one of their teams owns, holds a role on or
   * is paged for, and what nobody was given: that waits for everyone.
   */
  WaitingForYou = "waiting-for-you",
  // The rest: somebody else's to pick up.
  WaitingForOthers = "waiting-for-others",
}

// The views, in the order a page offers them.
export const ACTIVE_RECORDS_VIEWS: ReadonlyArray<ActiveRecordsView> = [
  ActiveRecordsView.All,
  ActiveRecordsView.NotAcknowledged,
  ActiveRecordsView.WaitingForYou,
  ActiveRecordsView.WaitingForOthers,
];

// The address's parameter that holds the view: ?view=not-acknowledged.
export const ACTIVE_RECORDS_VIEW_PARAM: string = "view";

// What the address asks for. Anything else opens everything not resolved.
export const getActiveRecordsView: (
  value: string | null | undefined,
) => ActiveRecordsView = (
  value: string | null | undefined,
): ActiveRecordsView => {
  return (
    ACTIVE_RECORDS_VIEWS.find((view: ActiveRecordsView): boolean => {
      return view === value;
    }) || ActiveRecordsView.All
  );
};

interface ActiveRecordsPage {
  page: PageMap;
  modelType: { new (): BaseModel };
  // The relation to the state a record is in.
  stateColumn: string;
  listPath: string;
  countPath: string;
}

const PAGES: Record<BellKind, ActiveRecordsPage> = {
  [BellKind.Incidents]: {
    page: PageMap.ACTIVE_INCIDENTS,
    modelType: Incident,
    stateColumn: "currentIncidentState",
    listPath: "/incident/active/get-list",
    countPath: "/incident/active/count",
  },
  [BellKind.Alerts]: {
    page: PageMap.ACTIVE_ALERTS,
    modelType: Alert,
    stateColumn: "currentAlertState",
    listPath: "/alert/active/get-list",
    countPath: "/alert/active/count",
  },
  [BellKind.AlertEpisodes]: {
    page: PageMap.ACTIVE_ALERT_EPISODES,
    modelType: AlertEpisode,
    stateColumn: "currentAlertState",
    listPath: "/alert-episode/active/get-list",
    countPath: "/alert-episode/active/count",
  },
  [BellKind.IncidentEpisodes]: {
    page: PageMap.ACTIVE_INCIDENT_EPISODES,
    modelType: IncidentEpisode,
    stateColumn: "currentIncidentState",
    listPath: "/incident-episode/active/get-list",
    countPath: "/incident-episode/active/count",
  },
};

// The records a page lists.
export const getActiveRecordsModelType: (kind: BellKind) => {
  new (): BaseModel;
} = (kind: BellKind): { new (): BaseModel } => {
  return PAGES[kind].modelType;
};

// The page, opened on a view. All is the page's own, and needs no query.
export const getActiveRecordsRoute: (
  kind: BellKind,
  view: ActiveRecordsView,
) => Route = (kind: BellKind, view: ActiveRecordsView): Route => {
  const route: Route = RouteUtil.populateRouteParams(
    RouteMap[PAGES[kind].page] as Route,
  );

  if (view === ActiveRecordsView.All) {
    return route;
  }

  return RouteUtil.addQuery(route, { [ACTIVE_RECORDS_VIEW_PARAM]: view });
};

// The list, read only from the records that are not resolved yet.
export const getActiveRecordsListUrl: (kind: BellKind) => URL = (
  kind: BellKind,
): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(PAGES[kind].listPath);
};

// How many there are, counted as the list is read.
export const getActiveRecordsCountUrl: (kind: BellKind) => URL = (
  kind: BellKind,
): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(PAGES[kind].countPath);
};

/*
 * What a view asks for, besides not being resolved yet (the server's).
 *
 * Not acknowledged is the state new ones start in - not "the state numbered
 * 1": states are dragged into any order, and the first one need not be where
 * new ones start. waitingFor asks for no column: the server takes it out of
 * the query and keeps what nobody has acknowledged and waits for the person
 * who asks, or for others alone, as it splits the bell's counts.
 */
export const getActiveRecordsQuery: <TModel extends BaseModel>(
  kind: BellKind,
  view: ActiveRecordsView,
) => Query<TModel> = <TModel extends BaseModel>(
  kind: BellKind,
  view: ActiveRecordsView,
): Query<TModel> => {
  const queries: Record<ActiveRecordsView, JSONObject> = {
    [ActiveRecordsView.All]: {},
    [ActiveRecordsView.NotAcknowledged]: {
      [PAGES[kind].stateColumn]: { isCreatedState: true },
    },
    [ActiveRecordsView.WaitingForYou]: { waitingFor: "me" },
    [ActiveRecordsView.WaitingForOthers]: { waitingFor: "others" },
  };

  return queries[view] as Query<TModel>;
};

/*
 * All Projects, beside a project's own Active Incidents: the way to this
 * list from where someone already looks at what is not resolved. Offered
 * only to someone in more than one project - by the projects the server
 * last said they belong to - for whom it shows more than the project open.
 */
export const getAllProjectsCardButtons: () => Array<CardButtonSchema> =
  (): Array<CardButtonSchema> => {
    const projectCount: number = PermissionGate.countProjectsTheUserBelongsTo();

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
          Navigation.navigate(
            getActiveRecordsRoute(BellKind.Incidents, ActiveRecordsView.All),
          );
        },
      },
    ];
  };
