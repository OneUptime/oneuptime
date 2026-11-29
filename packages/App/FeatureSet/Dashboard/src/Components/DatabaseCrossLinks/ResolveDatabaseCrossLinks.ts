import DataObservabilityApi from "../DataObservability/DataObservabilityApi";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DatabaseServerEndpoint from "Common/Models/DatabaseModels/DatabaseServerEndpoint";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import Route from "Common/Types/API/Route";
import {
  CloudResourceCategory,
  getCloudResourceTypeDescriptor,
} from "Common/Types/Cloud/CloudResourceCatalog";
import { DataObservabilityStoreSummary } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { DataStoreFamily } from "Common/Types/DataSecurity/DataStoreKind";
import ObjectID from "Common/Types/ObjectID";
import {
  CloudDatabaseMatchCandidate,
  DatabaseServerMatchCandidate,
  DataStoreMatchCandidate,
  findMatchingCloudDatabaseResource,
  findMatchingDatabaseServer,
  findMatchingDataStore,
} from "Common/Utils/DatabaseServer/DatabaseCrossLinkMatch";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * Cross-link resolver across OneUptime's four database perspectives (#11677):
 *   - Engine Performance (Databases / DatabaseServer)
 *   - Data Quality (Data Observability / DataStore table health)
 *   - Data Security (Data Security / DataStore sensitivity & posture)
 *   - Cloud Infrastructure (Cloud / CloudResource RDS, Cloud SQL, Azure SQL)
 *
 * Every read is best-effort and catches permission errors gracefully so a user
 * who only has access to some products sees only the perspectives they can open.
 */

export type DatabasePerspective =
  | "performance"
  | "quality"
  | "security"
  | "cloud";

export interface DatabasePerspectiveTarget {
  id: ObjectID;
  name: string;
  route: Route;
}

export interface ResolvedDatabaseCrossLinks {
  performance?: DatabasePerspectiveTarget | undefined;
  quality?: DatabasePerspectiveTarget | undefined;
  security?: DatabasePerspectiveTarget | undefined;
  cloud?: DatabasePerspectiveTarget | undefined;
}

const MATCH_FETCH_LIMIT: number = 250;

function routeForPerformance(id: ObjectID): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.DATABASE_SERVER_VIEW] as Route,
    { modelId: id },
  );
}

function routeForQuality(id: ObjectID): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.DATA_OBSERVABILITY_STORE_VIEW] as Route,
    { modelId: id },
  );
}

function routeForSecurity(id: ObjectID): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.DATA_SECURITY_STORE_VIEW] as Route,
    { modelId: id },
  );
}

function routeForCloud(id: ObjectID): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.CLOUD_RESOURCE_VIEW] as Route,
    { modelId: id },
  );
}

function extractCloudEndpoints(raw: unknown): Array<string> {
  if (!Array.isArray(raw)) {
    return [];
  }
  const endpoints: Array<string> = [];
  for (const item of raw) {
    if (typeof item === "string" && item.trim()) {
      endpoints.push(item.trim());
    } else if (item && typeof item === "object") {
      const rec: Record<string, unknown> = item as Record<string, unknown>;
      for (const key of [
        "endpoint",
        "address",
        "host",
        "hostname",
        "dnsName",
        "url",
      ]) {
        if (typeof rec[key] === "string" && (rec[key] as string).trim()) {
          endpoints.push((rec[key] as string).trim());
        }
      }
    }
  }
  return endpoints;
}

function isCloudDatabaseResource(resource: CloudResource): boolean {
  const descriptor: ReturnType<typeof getCloudResourceTypeDescriptor> =
    getCloudResourceTypeDescriptor(
      resource.cloudProvider,
      resource.cloudResourceType,
    );
  return descriptor?.category === CloudResourceCategory.Database;
}

export function isDatabaseLikeDataStoreFamily(
  family: string | null | undefined,
): boolean {
  return (
    family === DataStoreFamily.Database || family === DataStoreFamily.Warehouse
  );
}

async function fetchDatabaseServerCandidates(): Promise<
  Array<DatabaseServerMatchCandidate>
> {
  const [serversRes, endpointsRes]: [
    ListResult<DatabaseServer>,
    ListResult<DatabaseServerEndpoint>,
  ] = await Promise.all([
    ModelAPI.getList<DatabaseServer>({
      modelType: DatabaseServer,
      query: { isArchived: false },
      select: {
        _id: true,
        name: true,
        dbSystem: true,
        serverAddress: true,
      },
      sort: {},
      skip: 0,
      limit: MATCH_FETCH_LIMIT,
    }).catch((): ListResult<DatabaseServer> => {
      return { data: [], count: 0, skip: 0, limit: 0 };
    }),
    ModelAPI.getList<DatabaseServerEndpoint>({
      modelType: DatabaseServerEndpoint,
      query: {},
      select: {
        databaseServerId: true,
        endpoint: true,
      },
      sort: {},
      skip: 0,
      limit: MATCH_FETCH_LIMIT,
    }).catch((): ListResult<DatabaseServerEndpoint> => {
      return { data: [], count: 0, skip: 0, limit: 0 };
    }),
  ]);

  const endpointsByServerId: Map<string, Array<string>> = new Map();
  for (const ep of endpointsRes.data || []) {
    const serverId: string = ep.databaseServerId?.toString() || "";
    const endpoint: string = (ep.endpoint || "").trim();
    if (serverId && endpoint) {
      const list: Array<string> = endpointsByServerId.get(serverId) || [];
      list.push(endpoint);
      endpointsByServerId.set(serverId, list);
    }
  }

  return (serversRes.data || [])
    .filter((s: DatabaseServer): boolean => {
      return Boolean(s._id);
    })
    .map((s: DatabaseServer): DatabaseServerMatchCandidate => {
      const id: string = s._id!.toString();
      return {
        id,
        name: s.name || "",
        dbSystem: s.dbSystem,
        serverAddress: s.serverAddress,
        endpoints: endpointsByServerId.get(id) || [],
      };
    });
}

async function fetchDataStoreCandidates(): Promise<
  Array<DataStoreMatchCandidate>
> {
  const res: ListResult<DataStore> = await ModelAPI.getList<DataStore>({
    modelType: DataStore,
    query: { isArchived: false },
    select: {
      _id: true,
      name: true,
      kind: true,
      family: true,
      databaseServerId: true,
      tableHealthDatabaseServerId: true,
      cloudResourceId: true,
      providerResourceId: true,
      isTableHealthEnabled: true,
    },
    sort: {},
    skip: 0,
    limit: MATCH_FETCH_LIMIT,
  }).catch((): ListResult<DataStore> => {
    return { data: [], count: 0, skip: 0, limit: 0 };
  });

  return (res.data || [])
    .filter((store: DataStore): boolean => {
      return (
        Boolean(store._id) &&
        (!store.family || isDatabaseLikeDataStoreFamily(store.family))
      );
    })
    .map((store: DataStore): DataStoreMatchCandidate => {
      return {
        id: store._id!.toString(),
        name: store.name || "",
        kind: store.kind,
        family: store.family,
        databaseServerId: store.databaseServerId?.toString() || null,
        tableHealthDatabaseServerId:
          store.tableHealthDatabaseServerId?.toString() || null,
        cloudResourceId: store.cloudResourceId?.toString() || null,
        providerResourceId: store.providerResourceId || null,
        isTableHealthEnabled: Boolean(store.isTableHealthEnabled),
      };
    });
}

async function fetchCloudDatabaseCandidates(): Promise<
  Array<CloudDatabaseMatchCandidate>
> {
  const res: ListResult<CloudResource> = await ModelAPI.getList<CloudResource>({
    modelType: CloudResource,
    query: { isArchived: false },
    select: {
      _id: true,
      name: true,
      cloudProvider: true,
      cloudResourceType: true,
      providerResourceId: true,
      resourceIdentifier: true,
      cloudEndpoints: true,
    },
    sort: {},
    skip: 0,
    limit: MATCH_FETCH_LIMIT,
  }).catch((): ListResult<CloudResource> => {
    return { data: [], count: 0, skip: 0, limit: 0 };
  });

  return (res.data || [])
    .filter((r: CloudResource): boolean => {
      return Boolean(r._id) && isCloudDatabaseResource(r);
    })
    .map((r: CloudResource): CloudDatabaseMatchCandidate => {
      return {
        id: r._id!.toString(),
        name: r.name || "",
        cloudResourceType: r.cloudResourceType,
        providerResourceId: r.providerResourceId,
        resourceIdentifier: r.resourceIdentifier,
        cloudEndpoints: extractCloudEndpoints(r.cloudEndpoints),
      };
    });
}

/**
 * Resolves sibling perspectives for a DatabaseServer (Databases -> Engine Performance).
 */
export async function resolveCrossLinksForDatabaseServer(data: {
  databaseServerId: ObjectID;
  name: string;
  dbSystem?: string | null | undefined;
  serverAddress?: string | null | undefined;
  endpoints?: Array<string> | undefined;
}): Promise<ResolvedDatabaseCrossLinks> {
  const links: ResolvedDatabaseCrossLinks = {
    performance: {
      id: data.databaseServerId,
      name: data.name,
      route: routeForPerformance(data.databaseServerId),
    },
  };

  const hosts: Array<string | null | undefined> = [
    data.serverAddress,
    ...(data.endpoints || []),
  ];

  const [qualityStores, dataStores, cloudDatabases]: [
    Array<DataObservabilityStoreSummary>,
    Array<DataStoreMatchCandidate>,
    Array<CloudDatabaseMatchCandidate>,
  ] = await Promise.all([
    DataObservabilityApi.getStoresOfDatabaseServer(data.databaseServerId).catch(
      (): Array<DataObservabilityStoreSummary> => {
        return [];
      },
    ),
    fetchDataStoreCandidates(),
    fetchCloudDatabaseCandidates(),
  ]);

  const directQuality: DataObservabilityStoreSummary | undefined =
    qualityStores[0];
  if (
    directQuality?.dataStoreId &&
    ObjectID.isValidUUID(directQuality.dataStoreId)
  ) {
    const storeId: ObjectID = new ObjectID(directQuality.dataStoreId);
    links.quality = {
      id: storeId,
      name: directQuality.name || data.name,
      route: routeForQuality(storeId),
    };
  }

  const matchedStore: DataStoreMatchCandidate | null = findMatchingDataStore(
    {
      databaseServerId: data.databaseServerId.toString(),
      name: data.name,
      engine: data.dbSystem,
      hosts,
    },
    dataStores,
  );

  if (matchedStore) {
    const storeId: ObjectID = new ObjectID(matchedStore.id);
    links.security = {
      id: storeId,
      name: matchedStore.name || data.name,
      route: routeForSecurity(storeId),
    };

    if (!links.quality && matchedStore.isTableHealthEnabled) {
      links.quality = {
        id: storeId,
        name: matchedStore.name || data.name,
        route: routeForQuality(storeId),
      };
    }
  }

  const matchedCloud: CloudDatabaseMatchCandidate | null =
    findMatchingCloudDatabaseResource(
      {
        cloudResourceId: matchedStore?.cloudResourceId,
        providerResourceId: matchedStore?.providerResourceId,
        name: data.name,
        engine: data.dbSystem,
        hosts,
      },
      cloudDatabases,
    );

  if (matchedCloud) {
    const cloudId: ObjectID = new ObjectID(matchedCloud.id);
    links.cloud = {
      id: cloudId,
      name: matchedCloud.name || data.name,
      route: routeForCloud(cloudId),
    };
  }

  return links;
}

/**
 * Resolves sibling perspectives for a DataStore (opened in either Data
 * Observability or Data Security).
 */
export async function resolveCrossLinksForDataStore(data: {
  dataStoreId: ObjectID;
  active: "quality" | "security";
  name: string;
  kind?: string | null | undefined;
  family?: string | null | undefined;
  databaseServerId?: ObjectID | string | null | undefined;
  tableHealthDatabaseServerId?: ObjectID | string | null | undefined;
  cloudResourceId?: ObjectID | string | null | undefined;
  providerResourceId?: string | null | undefined;
  isTableHealthEnabled?: boolean | undefined;
  databaseServerName?: string | null | undefined;
}): Promise<ResolvedDatabaseCrossLinks> {
  const links: ResolvedDatabaseCrossLinks = {};

  if (data.active === "quality") {
    links.quality = {
      id: data.dataStoreId,
      name: data.name,
      route: routeForQuality(data.dataStoreId),
    };
  } else {
    links.security = {
      id: data.dataStoreId,
      name: data.name,
      route: routeForSecurity(data.dataStoreId),
    };
  }

  /*
   * If opened from Data Observability, attempt to read DataStore metadata to
   * check Data Security access & pick up exact FK pointers.
   */
  let dbServerId: string | null = data.databaseServerId?.toString() || null;
  let tableHealthDbServerId: string | null =
    data.tableHealthDatabaseServerId?.toString() || null;
  let cloudResourceId: string | null = data.cloudResourceId?.toString() || null;
  let providerResourceId: string | null = data.providerResourceId || null;
  let isTableHealthEnabled: boolean = Boolean(data.isTableHealthEnabled);

  if (data.active === "quality") {
    const fullStore: DataStore | null = await ModelAPI.getItem<DataStore>({
      modelType: DataStore,
      id: data.dataStoreId,
      select: {
        _id: true,
        name: true,
        databaseServerId: true,
        tableHealthDatabaseServerId: true,
        cloudResourceId: true,
        providerResourceId: true,
        isTableHealthEnabled: true,
      },
    }).catch((): null => {
      return null;
    });

    if (fullStore?._id) {
      links.security = {
        id: data.dataStoreId,
        name: fullStore.name || data.name,
        route: routeForSecurity(data.dataStoreId),
      };
      dbServerId = dbServerId || fullStore.databaseServerId?.toString() || null;
      tableHealthDbServerId =
        tableHealthDbServerId ||
        fullStore.tableHealthDatabaseServerId?.toString() ||
        null;
      cloudResourceId =
        cloudResourceId || fullStore.cloudResourceId?.toString() || null;
      providerResourceId =
        providerResourceId || fullStore.providerResourceId || null;
      isTableHealthEnabled =
        isTableHealthEnabled || Boolean(fullStore.isTableHealthEnabled);
    }
  } else if (isTableHealthEnabled) {
    links.quality = {
      id: data.dataStoreId,
      name: data.name,
      route: routeForQuality(data.dataStoreId),
    };
  }

  const [dbServers, cloudDatabases]: [
    Array<DatabaseServerMatchCandidate>,
    Array<CloudDatabaseMatchCandidate>,
  ] = await Promise.all([
    fetchDatabaseServerCandidates(),
    fetchCloudDatabaseCandidates(),
  ]);

  const matchedServer: DatabaseServerMatchCandidate | null =
    findMatchingDatabaseServer(
      {
        databaseServerId: dbServerId,
        tableHealthDatabaseServerId: tableHealthDbServerId,
        name: data.databaseServerName || data.name,
        engine: data.kind,
        hosts: [data.name, data.databaseServerName],
        providerResourceId,
      },
      dbServers,
    );

  if (matchedServer) {
    const serverId: ObjectID = new ObjectID(matchedServer.id);
    links.performance = {
      id: serverId,
      name: matchedServer.name || data.name,
      route: routeForPerformance(serverId),
    };
  }

  const matchedCloud: CloudDatabaseMatchCandidate | null =
    findMatchingCloudDatabaseResource(
      {
        cloudResourceId,
        providerResourceId,
        name: data.name,
        engine: data.kind,
        hosts: [data.name, matchedServer?.serverAddress],
      },
      cloudDatabases,
    );

  if (matchedCloud) {
    const cloudId: ObjectID = new ObjectID(matchedCloud.id);
    links.cloud = {
      id: cloudId,
      name: matchedCloud.name || data.name,
      route: routeForCloud(cloudId),
    };
  }

  return links;
}

/**
 * Resolves sibling perspectives for a CloudResource of category Database
 * (AWS RDS / Aurora, Google Cloud SQL, Azure SQL / PostgreSQL / MySQL).
 */
export async function resolveCrossLinksForCloudDatabase(data: {
  cloudResourceId: ObjectID;
  name: string;
  cloudResourceType?: string | null | undefined;
  providerResourceId?: string | null | undefined;
  cloudEndpoints?: unknown;
}): Promise<ResolvedDatabaseCrossLinks> {
  const links: ResolvedDatabaseCrossLinks = {
    cloud: {
      id: data.cloudResourceId,
      name: data.name,
      route: routeForCloud(data.cloudResourceId),
    },
  };

  const hosts: Array<string> = extractCloudEndpoints(data.cloudEndpoints);

  const [dbServers, dataStores]: [
    Array<DatabaseServerMatchCandidate>,
    Array<DataStoreMatchCandidate>,
  ] = await Promise.all([
    fetchDatabaseServerCandidates(),
    fetchDataStoreCandidates(),
  ]);

  const matchedStore: DataStoreMatchCandidate | null = findMatchingDataStore(
    {
      cloudResourceId: data.cloudResourceId.toString(),
      providerResourceId: data.providerResourceId,
      name: data.name,
      engine: data.cloudResourceType,
      hosts,
    },
    dataStores,
  );

  if (matchedStore) {
    const storeId: ObjectID = new ObjectID(matchedStore.id);
    links.security = {
      id: storeId,
      name: matchedStore.name || data.name,
      route: routeForSecurity(storeId),
    };
    if (matchedStore.isTableHealthEnabled) {
      links.quality = {
        id: storeId,
        name: matchedStore.name || data.name,
        route: routeForQuality(storeId),
      };
    }
  }

  const matchedServer: DatabaseServerMatchCandidate | null =
    findMatchingDatabaseServer(
      {
        databaseServerId: matchedStore?.databaseServerId,
        tableHealthDatabaseServerId: matchedStore?.tableHealthDatabaseServerId,
        name: data.name,
        engine: data.cloudResourceType,
        hosts,
        providerResourceId: data.providerResourceId,
      },
      dbServers,
    );

  if (matchedServer) {
    const serverId: ObjectID = new ObjectID(matchedServer.id);
    links.performance = {
      id: serverId,
      name: matchedServer.name || data.name,
      route: routeForPerformance(serverId),
    };
  }

  return links;
}
