import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../ResourceOwners/ResourceFacet";
import { buildEntityFacetQuery } from "../ResourceOwners/FacetColumnQuery";
import {
  MONITOR_SITE_FACET_KEY,
  MONITOR_SITE_FACET_QUERY_FIELD,
} from "./MonitorFacets";
import { MONITOR_SITE_FIELD_TITLE } from "./MonitorSiteField";

/*
 * The Network Site chip of the Monitors list (issue #22009): the monitors at
 * one site or several, and - "is empty" - the ones nobody has put at a site
 * yet. The chip of the Devices list, over the monitors' own column.
 */

// How many sites the picker lists before it is searched.
const SITES_LISTED: number = 50;

async function readSites(data: {
  query: Record<string, unknown>;
  limit: number;
}): Promise<Array<FilterChipDropdownOption>> {
  const result: ListResult<NetworkSite> = await ModelAPI.getList<NetworkSite>({
    modelType: NetworkSite,
    query: data.query as Query<NetworkSite>,
    limit: data.limit,
    skip: 0,
    select: { _id: true, name: true },
    sort: { name: SortOrder.Ascending },
  });

  return result.data.map((site: NetworkSite): FilterChipDropdownOption => {
    return {
      value: site.id?.toString() || "",
      label: site.name?.toString() || "",
    };
  });
}

export const MONITOR_SITE_FACET: ResourceFacet = {
  key: MONITOR_SITE_FACET_KEY,
  queryField: MONITOR_SITE_FACET_QUERY_FIELD,
  label: MONITOR_SITE_FIELD_TITLE,
  icon: IconProp.BuildingOffice,
  isMultiSelect: true,
  searchPlaceholder: "Search sites...",
  supportedOperators: ["is", "is_not", "is_empty", "is_not_empty"],
  loadOptions: async (
    projectId: ObjectID,
    searchTerm: string,
  ): Promise<Array<FilterChipDropdownOption>> => {
    const name: string = searchTerm.trim();

    return await readSites({
      query: {
        projectId: projectId,
        ...(name ? { name: new Search(name) } : {}),
      },
      limit: SITES_LISTED,
    });
  },
  resolveOptions: async (
    projectId: ObjectID,
    values: Array<string>,
  ): Promise<Array<FilterChipDropdownOption>> => {
    if (values.length === 0) {
      return [];
    }

    return await readSites({
      query: { projectId: projectId, _id: new Includes(values) },
      limit: values.length,
    });
  },
  toQueryValue: (values: Array<string>, operator: FilterOperator): unknown => {
    return buildEntityFacetQuery(values, operator, true);
  },
};
