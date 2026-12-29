import { HomeOwnerFacets, getOwnerFilteredListQuery } from "./HomeOwnerFilter";
import PageMap from "../../Utils/PageMap";
import { getWholeListQuery } from "../../Utils/RememberingLists";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Dictionary from "Common/Types/Dictionary";

/*
 * Where something Home counts opens: the list in the product it belongs to,
 * in the current project (#6857) - Home keeps no lists of its own. When that
 * list holds more than Home counted, as the SLOs list does for SLOs at risk,
 * `query` carries the list's own filters, already encoded for the address
 * (TableFilterUrlState.getLinkQueryParams), so it opens showing exactly what
 * the number counted. While Home is filtered by owner (#12701),
 * `ownerFacets` sets the list's Owner chip to the same people and teams; while
 * it is not, the list opens whole, whatever its reader last filtered it by
 * (#16266): the number counted everybody's.
 */
export type GetHomeListRouteFunction = (
  pageMap: PageMap,
  query?: Dictionary<string> | undefined,
  ownerFacets?: HomeOwnerFacets | null | undefined,
) => Route;

export const getHomeListRoute: GetHomeListRouteFunction = (
  pageMap: PageMap,
  query?: Dictionary<string> | undefined,
  ownerFacets?: HomeOwnerFacets | null | undefined,
): Route => {
  const route: Route = RouteUtil.populateRouteParams(
    RouteMap[pageMap] as Route,
  );

  const params: Dictionary<string> | undefined = getOwnerFilteredListQuery({
    pageMap: pageMap,
    query: ownerFacets ? query : { ...getWholeListQuery(pageMap), ...query },
    ownerFacets: ownerFacets,
  });

  if (!params || Object.keys(params).length === 0) {
    return route;
  }

  return route.addQueryParams(params);
};
