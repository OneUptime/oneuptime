/*
 * The names an Affected Resources cell lists, in the order it lists them
 * (AffectedResourcesCell): concrete affected resources first — hosts, network
 * devices, Kubernetes clusters, Docker and Podman hosts, Proxmox clusters,
 * OpenStack clouds, vCenters, XCP-ng pools, Ceph clusters, storage arrays,
 * Docker Swarm clusters, IoT fleets, databases, cloud resources, network
 * sites, services and SLOs — and monitors last.
 *
 * Concrete resources come ahead of monitors because a monitor is the check
 * that noticed a problem while the rest are the infrastructure or services
 * actually affected (the same precedence the Dynamics 365 template uses). For
 * standalone endpoint monitors (Website, API, Ping, Synthetic) with no linked
 * resource, monitors still appear.
 *
 * A list's CSV export writes these for its Affected Resources column, so the
 * file names a row's resources the way the row draws them.
 *
 * React-free, so a plain unit test can import it. Keep the order in step
 * with AffectedResourcesCell: AlertsTableAffectedResources draws the cell
 * and reads the two side by side.
 */

export interface NamedResource {
  name?: string | undefined;
}

export interface AffectedResourceLists {
  hosts?: Array<NamedResource> | undefined;
  networkDevices?: Array<NamedResource> | undefined;
  kubernetesClusters?: Array<NamedResource> | undefined;
  dockerHosts?: Array<NamedResource> | undefined;
  podmanHosts?: Array<NamedResource> | undefined;
  proxmoxClusters?: Array<NamedResource> | undefined;
  openStackClouds?: Array<NamedResource> | undefined;
  vmwareVCenters?: Array<NamedResource> | undefined;
  xcpNgPools?: Array<NamedResource> | undefined;
  cephClusters?: Array<NamedResource> | undefined;
  storageArrays?: Array<NamedResource> | undefined;
  dockerSwarmClusters?: Array<NamedResource> | undefined;
  iotFleets?: Array<NamedResource> | undefined;
  databaseServers?: Array<NamedResource> | undefined;
  cloudResources?: Array<NamedResource> | undefined;
  networkSites?: Array<NamedResource> | undefined;
  services?: Array<NamedResource> | undefined;
  serviceLevelObjectives?: Array<NamedResource> | undefined;
  monitors?: Array<NamedResource> | undefined;
}

// The cell's order, list by list: concrete affected resources first, monitors last.
export const AFFECTED_RESOURCE_LIST_ORDER: ReadonlyArray<
  keyof AffectedResourceLists
> = [
  "hosts",
  "networkDevices",
  "kubernetesClusters",
  "dockerHosts",
  "podmanHosts",
  "proxmoxClusters",
  "openStackClouds",
  "vmwareVCenters",
  "xcpNgPools",
  "cephClusters",
  "storageArrays",
  "dockerSwarmClusters",
  "iotFleets",
  "databaseServers",
  "cloudResources",
  "networkSites",
  "services",
  "serviceLevelObjectives",
  "monitors",
];

export type HasConcreteAffectedResourcesFunction = (
  lists: AffectedResourceLists,
) => boolean;

/*
 * Whether the record has any concrete affected resource linked — anything
 * other than a monitor. On alerts, Alert.monitor is the single triggering
 * sensor: shown as a fallback when no concrete resource is attached (for
 * Website, API, Ping or Synthetic monitors), and omitted from Affected
 * Resources once a concrete resource is linked so single-CI alerts don't look
 * duplicated beside their monitor.
 */
export const hasConcreteAffectedResources: HasConcreteAffectedResourcesFunction =
  (lists: AffectedResourceLists): boolean => {
    for (const listName of AFFECTED_RESOURCE_LIST_ORDER) {
      if (listName === "monitors") {
        continue;
      }

      if ((lists[listName] || []).length > 0) {
        return true;
      }
    }

    return false;
  };

export type GetPreferredAffectedResourceKeysFunction = (
  facetSaveState: Record<string, unknown> | null | undefined,
) => Array<string>;

/*
 * Active "Affected Resources" filter picks (`${type}:${id}`) from
 * useResourceOwners's facetSaveState when the operator is inclusive ("is").
 * AffectedResourcesCell uses these to surface a matched resource in its
 * primary visible slot so filtered rows visibly match the active filter.
 */
export const getPreferredAffectedResourceKeys: GetPreferredAffectedResourceKeysFunction =
  (
    facetSaveState: Record<string, unknown> | null | undefined,
  ): Array<string> => {
    if (!facetSaveState || typeof facetSaveState !== "object") {
      return [];
    }

    const operators: unknown = facetSaveState["facetOperators"];
    const operator: unknown =
      operators && typeof operators === "object"
        ? (operators as Record<string, unknown>)["affectedResources"]
        : undefined;

    if (operator !== undefined && operator !== "is") {
      return [];
    }

    const selections: unknown = facetSaveState["facetSelections"];
    const picked: unknown =
      selections && typeof selections === "object"
        ? (selections as Record<string, unknown>)["affectedResources"]
        : undefined;

    if (!Array.isArray(picked)) {
      return [];
    }

    return picked.filter((entry: unknown): entry is string => {
      return typeof entry === "string" && entry.includes(":");
    });
  };

/*
 * Joined the way a CSV cell joins several values (TableColumnsToCsv), so the
 * column reads like every other list's multi-value column.
 */
export const AFFECTED_RESOURCES_EXPORT_SEPARATOR: string = "; ";

export type GetAffectedResourceNamesFunction = (
  lists: AffectedResourceLists,
) => Array<string>;

/*
 * Every named resource, concrete resources first and monitors last. A resource
 * with no name is left out, and a name already listed is not listed again, as
 * TableColumnsToCsv does for any cell built from several fields.
 */
export const getAffectedResourceNames: GetAffectedResourceNamesFunction = (
  lists: AffectedResourceLists,
): Array<string> => {
  const names: Array<string> = [];

  for (const listName of AFFECTED_RESOURCE_LIST_ORDER) {
    for (const resource of lists[listName] || []) {
      const name: string = (resource?.name || "").toString().trim();

      if (name && !names.includes(name)) {
        names.push(name);
      }
    }
  }

  return names;
};

export type GetAffectedResourcesExportValueFunction = (
  lists: AffectedResourceLists,
) => string;

// The text of an Affected Resources cell in a CSV export.
export const getAffectedResourcesExportValue: GetAffectedResourcesExportValueFunction =
  (lists: AffectedResourceLists): string => {
    return getAffectedResourceNames(lists).join(
      AFFECTED_RESOURCES_EXPORT_SEPARATOR,
    );
  };
