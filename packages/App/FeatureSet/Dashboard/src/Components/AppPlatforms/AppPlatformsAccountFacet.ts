import { getCloudProviderLabel } from "Common/Types/Cloud/CloudPlatform";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import { buildEnumFacetQuery } from "../ResourceOwners/FacetColumnQuery";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../ResourceOwners/ResourceFacet";

/*
 * APP PLATFORMS' LISTS, BY CLOUD ACCOUNT.
 *
 * An environment is one per platform, account and Region, named by its own
 * telemetry (cloud.account.id): the account an app runs in. Both of App
 * Platforms' lists - All Environments and All Apps - have a Cloud Account
 * chip, which keeps to the environments of the accounts picked (an app by
 * its environment's account), or to every other one.
 *
 * It is also how a count shown elsewhere reaches the rows behind it: Cloud's
 * Overview counts the environments and apps in the accounts Cloud reads,
 * and each count links to its list with the chip already set to those
 * accounts (AppPlatformsListRoutes) - visibly, editable and clearable.
 *
 * React-free, and free of the route map, so App's tests can read it.
 */

// All Environments' table (Pages/AppPlatforms/Environments.tsx): its id, and the namespace of its URL state.
export const APP_PLATFORMS_ENVIRONMENTS_TABLE_ID: string =
  "cloud-resources-table";

// All Apps' table (Pages/AppPlatforms/Apps.tsx).
export const APP_PLATFORMS_APPS_TABLE_ID: string = "app-platforms-apps-table";

// The chip's key in each list's facet state, and the environment's column it reads.
export const CLOUD_ACCOUNT_FACET_KEY: string = "cloudAccountId";

export const CLOUD_ACCOUNT_FACET_LABEL: string =
  translationKey("Cloud Account");

// One of these accounts, or none of them.
export const CLOUD_ACCOUNT_FACET_OPERATORS: Array<FilterOperator> = [
  "is",
  "is_not",
];

// The app's relation to the environment it runs in: All Apps' chip filters through it.
export const APPS_ENVIRONMENT_RELATION: string = "cloudResource";

// What the chip reads of an environment.
export interface CloudAccountEnvironment {
  cloudProvider?: string | null | undefined;
  cloudAccountId?: string | null | undefined;
}

/*
 * The accounts the environments are in, each once, as the chip offers them:
 * the account as its telemetry names it (the value the list is filtered
 * by, exactly as stored), under its cloud's name. An environment that names
 * no account offers none. By cloud, then by account.
 */
export function getCloudAccountFacetOptions(
  environments: ReadonlyArray<CloudAccountEnvironment>,
): Array<FilterChipDropdownOption> {
  const byAccount: Map<string, string> = new Map<string, string>();

  for (const environment of environments) {
    const accountId: string = (environment.cloudAccountId || "").trim();

    if (accountId && !byAccount.has(accountId)) {
      byAccount.set(
        accountId,
        getCloudProviderLabel((environment.cloudProvider || "").trim()),
      );
    }
  }

  return Array.from(byAccount.entries())
    .sort((first: [string, string], second: [string, string]): number => {
      return (
        first[1].localeCompare(second[1]) || first[0].localeCompare(second[0])
      );
    })
    .map(
      ([accountId, provider]: [string, string]): FilterChipDropdownOption => {
        return {
          value: accountId,
          label: accountId,
          icon: IconProp.Cloud,
          ...(provider ? { group: provider } : {}),
        };
      },
    );
}

/*
 * The filter on an environment's account, for the accounts picked - or, for
 * "is not", for every other account, an environment that names none kept
 * too, as every "is not" keeps an empty value (#10581). Both lists' chips
 * write it: All Environments on the environment itself, All Apps on the
 * environment each app runs in. So the same chip set the same way keeps
 * the same environments on both lists. Undefined when the pick asks
 * nothing.
 */
export function getCloudAccountQueryValue(
  values: Array<string>,
  operator: FilterOperator,
): unknown {
  return buildEnumFacetQuery(values, operator, true);
}

/*
 * What All Apps' chip adds to the list's filter on the environment each app
 * runs in: the environment's account. The list's own filter on it (App
 * Platforms' environments, archived ones left out) stays: the chip only
 * narrows it (mergeQueryValue, below).
 */
export function getAppsCloudAccountQueryValue(
  values: Array<string>,
  operator: FilterOperator,
): JSONObject | undefined {
  const accountQuery: unknown = getCloudAccountQueryValue(values, operator);

  if (accountQuery === undefined) {
    return undefined;
  }

  return { cloudAccountId: accountQuery } as JSONObject;
}

// All Environments' chip: the accounts its environments are in, read once.
export function getEnvironmentsCloudAccountFacet(
  fetchOptions: (
    projectId: ObjectID,
  ) => Promise<Array<FilterChipDropdownOption>>,
): ResourceFacet {
  return {
    key: CLOUD_ACCOUNT_FACET_KEY,
    label: CLOUD_ACCOUNT_FACET_LABEL,
    icon: IconProp.Cloud,
    isMultiSelect: true,
    supportedOperators: CLOUD_ACCOUNT_FACET_OPERATORS,
    fetchOptions: fetchOptions,
    toQueryValue: (
      values: Array<string>,
      operator: FilterOperator,
    ): unknown => {
      return getCloudAccountQueryValue(values, operator);
    },
  };
}

/*
 * All Apps' chip: the accounts All Environments' chip offers, read once,
 * and an app kept by its environment's account - asked through the
 * environment the app runs in, which the database joins (#12685).
 *
 * It worked the accounts out from every environment the page had read
 * first, the first 10,000, and asked for the ids of the environments in
 * them: an IN list of up to 10,000 environment ids, sent again with every
 * page, sort and count of the list, and an environment past the first
 * 10,000 was never in it.
 */
export function getAppsCloudAccountFacet(
  fetchOptions: (
    projectId: ObjectID,
  ) => Promise<Array<FilterChipDropdownOption>>,
): ResourceFacet {
  return {
    key: CLOUD_ACCOUNT_FACET_KEY,
    label: CLOUD_ACCOUNT_FACET_LABEL,
    icon: IconProp.Cloud,
    isMultiSelect: true,
    supportedOperators: CLOUD_ACCOUNT_FACET_OPERATORS,
    fetchOptions: fetchOptions,
    queryField: APPS_ENVIRONMENT_RELATION,
    /*
     * "Is empty" (only a hand-edited address asks it) is about the
     * environment's account, never whether the app has an environment.
     */
    handlesValuelessOperators: true,
    toQueryValue: (
      values: Array<string>,
      operator: FilterOperator,
    ): unknown => {
      return getAppsCloudAccountQueryValue(values, operator);
    },
    // Added to the list's own filter on the environment, never in its place.
    mergeQueryValue: (existing: unknown, incoming: unknown): unknown => {
      return {
        ...(existing as JSONObject),
        ...(incoming as JSONObject),
      };
    },
  };
}
