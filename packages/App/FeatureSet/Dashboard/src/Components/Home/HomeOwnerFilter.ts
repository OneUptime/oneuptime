import {
  OwnerTables,
  isOwnerFilterRefusedForAny,
} from "../ResourceOwners/OwnerFilterPermission";
import { FilterOperator } from "../ResourceOwners/FilterChipDropdownTypes";
import { SLOS_TABLE_ID } from "../Slo/SloStatusSummaryTiles";
import PageMap from "../../Utils/PageMap";
import {
  ALERTS_LIST_URL_STATE_KEY,
  ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY,
  INCIDENTS_LIST_URL_STATE_KEY,
  MONITORS_LIST_URL_STATE_KEY,
  SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY,
} from "../../Utils/ListUrlStateKeys";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import { RememberedList } from "Common/UI/Utils/RememberedFilters";
import TableFilterUrlState from "Common/UI/Utils/TableFilterUrlState";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import MonitorOwnerTeam from "Common/Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "Common/Models/DatabaseModels/MonitorOwnerUser";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import ServiceLevelObjectiveOwnerTeam from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerTeam";
import ServiceLevelObjectiveOwnerUser from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerUser";

/*
 * HOME, FILTERED BY OWNER (#12701).
 *
 * Several teams share one project, and Home showed each of them every
 * team's open work. The Owner chip every list has - the same chip, from the
 * same hook (useResourceOwners) - now narrows Home too: its headline, its
 * five numbers, Needs attention and Upcoming maintenance count and list only
 * what the chip matches - what the people and teams picked own, or, as the
 * chip can also match, what they do not own, what has no owner or what has
 * any. Ownership is the lists' own: a record is someone's when they, or a
 * team, are among its owners, and a team never stands for its members.
 *
 * What stays the project's: Your project (what the project is made of) and
 * Explore OneUptime (the products). The products' own open work - security
 * cases, playbook runs, data issues, exceptions, AI insights - has no owners,
 * and Setup health is the project's setup, so neither is shown while Home is
 * filtered.
 *
 * Kept in the address as every list's chips are ("home-facets"), so a
 * filtered Home can be bookmarked and shared, and Back returns to it - and
 * remembered, so that Home opens for a team's responder as they left it
 * (#16266). A filter set another day must never hide an incident unseen:
 * the chip stands right above what it narrows, Home's words say that it is
 * filtered, and the bell counts what waits for the reader whatever Home
 * leaves out.
 */

// Where Home keeps its chips in its address: "home-facets".
export const HOME_URL_STATE_KEY: string = "home";

// And the kind picked under Needs attention: ?attention=alerts.
export const HOME_ATTENTION_PARAM: string = "attention";

// What Home remembers for its reader, for useRememberedFilters.
export const HOME_REMEMBERED_FILTERS: RememberedList = {
  listKey: HOME_URL_STATE_KEY,
  pageParams: [HOME_ATTENTION_PARAM],
};

/*
 * The kinds Home counts and lists by owner, with their owner tables. The
 * chip is offered only to someone who may filter every one of them by its
 * owners: a number left unfiltered under an owner filter would count other
 * teams' work as theirs.
 */
export const HOME_OWNER_FILTER_KINDS: ReadonlyArray<OwnerTables> = [
  {
    ownerUserModelType: IncidentOwnerUser,
    ownerTeamModelType: IncidentOwnerTeam,
    resourceIdField: "incidentId",
  },
  {
    ownerUserModelType: AlertOwnerUser,
    ownerTeamModelType: AlertOwnerTeam,
    resourceIdField: "alertId",
  },
  {
    ownerUserModelType: MonitorOwnerUser,
    ownerTeamModelType: MonitorOwnerTeam,
    resourceIdField: "monitorId",
  },
  {
    ownerUserModelType: ScheduledMaintenanceOwnerUser,
    ownerTeamModelType: ScheduledMaintenanceOwnerTeam,
    resourceIdField: "scheduledMaintenanceId",
  },
  {
    ownerUserModelType: ServiceLevelObjectiveOwnerUser,
    ownerTeamModelType: ServiceLevelObjectiveOwnerTeam,
    resourceIdField: "serviceLevelObjectiveId",
  },
];

// Whether the signed-in user may filter Home by owner: every kind, or none.
export const isHomeOwnerFilterRefused: () => boolean = (): boolean => {
  return isOwnerFilterRefusedForAny(HOME_OWNER_FILTER_KINDS);
};

/*
 * The Owner chip's selection, as a list's own Owner chip reads it back from
 * its address (FacetSelectionState): the people and teams ("user:<id>",
 * "team:<id>") and how they are matched.
 */
export interface HomeOwnerFacets {
  selectedOwnerKeys: Array<string>;
  ownerOperator: FilterOperator;
}

/*
 * The lists Home's numbers, its View all links and Upcoming maintenance
 * open, by the key each keeps its chips under. A list missing here opens as
 * it always did.
 */
export const HOME_LIST_URL_STATE_KEYS: Partial<Record<PageMap, string>> = {
  [PageMap.UNRESOLVED_INCIDENTS]: INCIDENTS_LIST_URL_STATE_KEY,
  [PageMap.UNRESOLVED_ALERTS]: ALERTS_LIST_URL_STATE_KEY,
  [PageMap.MONITORS_INOPERATIONAL]: MONITORS_LIST_URL_STATE_KEY,
  [PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS]:
    SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY,
  [PageMap.SLOS]: SLOS_TABLE_ID,
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS]:
    ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY,
};

// The chips a link already sets on a list, read back from its encoded parameter.
const readLinkFacets: (value: string | undefined) => JSONObject = (
  value: string | undefined,
): JSONObject => {
  if (!value) {
    return {};
  }

  try {
    const parsed: unknown = JSON.parse(decodeURIComponent(value));

    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as JSONObject)
      : {};
  } catch {
    return {};
  }
};

/*
 * A link's query to one of those lists with Home's owner filter set on the
 * list's Owner chip, beside any chips of the list's own the link already
 * sets (the SLOs list showing the SLOs at risk): one parameter, as the
 * list's bar writes it, so the list opens showing exactly what Home counted,
 * with the chips in sight to change or clear.
 */
export const getOwnerFilteredListQuery: (data: {
  pageMap: PageMap;
  query?: Dictionary<string> | undefined;
  ownerFacets?: HomeOwnerFacets | null | undefined;
}) => Dictionary<string> | undefined = (data: {
  pageMap: PageMap;
  query?: Dictionary<string> | undefined;
  ownerFacets?: HomeOwnerFacets | null | undefined;
}): Dictionary<string> | undefined => {
  const listKey: string | undefined = HOME_LIST_URL_STATE_KEYS[data.pageMap];

  if (!data.ownerFacets || !listKey) {
    return data.query;
  }

  const paramName: string = TableFilterUrlState.getParamName(listKey, "facets");

  return {
    ...(data.query || {}),
    ...TableFilterUrlState.getLinkQueryParams(listKey, {
      facets: {
        ...readLinkFacets(data.query?.[paramName]),
        selectedOwnerKeys: [...data.ownerFacets.selectedOwnerKeys],
        ownerOperator: data.ownerFacets.ownerOperator,
      },
    }),
  };
};
