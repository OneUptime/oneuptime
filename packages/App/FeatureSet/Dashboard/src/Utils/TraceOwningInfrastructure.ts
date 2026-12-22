import Host from "Common/Models/DatabaseModels/Host";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  DatabaseEntityEndpoint,
  getDatabaseEntityEndpoint,
  resolveDatabaseServerIdForEndpoint,
} from "../Components/Inventory/ResolveTypedRowLink";
import PageMap from "./PageMap";
import RouteMap, { RouteUtil } from "./RouteMap";

/*
 * OWNING INFRASTRUCTURE LINKS FROM TRACE & SPAN ATTRIBUTES (#11684).
 *
 * Resolves Kubernetes Pods (`k8s.pod.name`), Hosts (`host.name`), and
 * Databases (`db.system` / `db.system.name` + `server.address`) referenced
 * by a trace or span straight to their owning pages in OneUptime.
 *
 * Best-effort throughout: unresolved infrastructure is silently omitted so a
 * missing cluster/host/database row never errors or points to a broken page.
 */

export type TraceInfrastructureKind = "pod" | "host" | "database";

export interface TracePodCue {
  podName: string;
  clusterName?: string | undefined;
  namespace?: string | undefined;
  inventoryId?: string | undefined;
}

export interface TraceDatabaseCue {
  dbSystem: string;
  serverAddress: string;
  serverPort?: string | number | undefined;
}

export interface TraceInfrastructureCues {
  pods: Array<TracePodCue>;
  hosts: Array<string>;
  databases: Array<TraceDatabaseCue>;
}

export interface TraceInfrastructureLink {
  kind: TraceInfrastructureKind;
  name: string;
  subtitle?: string | undefined;
  route: Route;
  /** Span attribute keys whose row should carry a direct link pill in TraceSpanPanel. */
  attributeKeys: Array<string>;
}

export interface TraceInfrastructureResolution {
  links: Array<TraceInfrastructureLink>;
  podNames: Array<string>;
  hostNames: Array<string>;
}

const MAX_ITEMS_PER_KIND: number = 10;

function readStringAttr(
  attributes: JSONObject | undefined,
  keys: Array<string>,
): string | undefined {
  if (!attributes) {
    return undefined;
  }

  for (const key of keys) {
    const raw: unknown = attributes[key];
    if (typeof raw === "string" && raw.trim().length > 0) {
      return raw.trim();
    }
  }

  return undefined;
}

function readPortAttr(
  attributes: JSONObject | undefined,
  keys: Array<string>,
): string | number | undefined {
  if (!attributes) {
    return undefined;
  }

  for (const key of keys) {
    const raw: unknown = attributes[key];
    if (typeof raw === "number" && Number.isFinite(raw)) {
      return raw;
    }
    if (typeof raw === "string" && raw.trim().length > 0) {
      return raw.trim();
    }
  }

  return undefined;
}

export function extractInfrastructureCuesFromAttributes(
  attributes: JSONObject | undefined,
): TraceInfrastructureCues {
  const pods: Array<TracePodCue> = [];
  const hosts: Array<string> = [];
  const databases: Array<TraceDatabaseCue> = [];

  if (!attributes) {
    return { pods, hosts, databases };
  }

  const podName: string | undefined = readStringAttr(attributes, [
    "k8s.pod.name",
    "resource.k8s.pod.name",
  ]);
  const clusterName: string | undefined = readStringAttr(attributes, [
    "k8s.cluster.name",
    "resource.k8s.cluster.name",
  ]);
  const namespace: string | undefined = readStringAttr(attributes, [
    "k8s.namespace.name",
    "resource.k8s.namespace.name",
  ]);

  if (podName) {
    pods.push({ podName, clusterName, namespace });
  }

  const hostName: string | undefined = readStringAttr(attributes, [
    "host.name",
    "resource.host.name",
  ]);

  if (hostName) {
    hosts.push(hostName);
  }

  const dbSystem: string | undefined = readStringAttr(attributes, [
    "db.system.name",
    "db.system",
  ]);
  const serverAddress: string | undefined = readStringAttr(attributes, [
    "server.address",
    "net.peer.name",
  ]);
  const serverPort: string | number | undefined = readPortAttr(attributes, [
    "server.port",
    "net.peer.port",
  ]);

  if (dbSystem && serverAddress) {
    databases.push({ dbSystem, serverAddress, serverPort });
  }

  return { pods, hosts, databases };
}

export function collectTraceInfrastructureCues(
  attributesList: ReadonlyArray<JSONObject | undefined>,
): TraceInfrastructureCues {
  const podsByKey: Map<string, TracePodCue> = new Map();
  const hostsSet: Set<string> = new Set();
  const databasesByKey: Map<string, TraceDatabaseCue> = new Map();

  for (const attrs of attributesList) {
    const single: TraceInfrastructureCues =
      extractInfrastructureCuesFromAttributes(attrs);

    for (const pod of single.pods) {
      const key: string = `${pod.clusterName || ""}\u0000${pod.podName}`;
      const existing: TracePodCue | undefined = podsByKey.get(key);
      if (!existing) {
        if (podsByKey.size < MAX_ITEMS_PER_KIND) {
          podsByKey.set(key, pod);
        }
      } else {
        if (!existing.clusterName && pod.clusterName) {
          existing.clusterName = pod.clusterName;
        }
        if (!existing.namespace && pod.namespace) {
          existing.namespace = pod.namespace;
        }
      }
    }

    for (const host of single.hosts) {
      if (hostsSet.size < MAX_ITEMS_PER_KIND) {
        hostsSet.add(host);
      }
    }

    for (const db of single.databases) {
      const key: string = `${db.dbSystem.toLowerCase()}\u0000${db.serverAddress.toLowerCase()}\u0000${db.serverPort ?? ""}`;
      if (
        !databasesByKey.has(key) &&
        databasesByKey.size < MAX_ITEMS_PER_KIND
      ) {
        databasesByKey.set(key, db);
      }
    }
  }

  return {
    pods: Array.from(podsByKey.values()),
    hosts: Array.from(hostsSet),
    databases: Array.from(databasesByKey.values()),
  };
}

export async function resolveTraceOwningInfrastructure(data: {
  podEntityKeys?: Array<string> | undefined;
  attributesList?: ReadonlyArray<JSONObject | undefined> | undefined;
}): Promise<TraceInfrastructureResolution> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const cues: TraceInfrastructureCues = collectTraceInfrastructureCues(
    data.attributesList || [],
  );

  // Enrich pods from InventoryItem when podEntityKeys were collected from spans.
  const podEntityKeys: Array<string> = (data.podEntityKeys || []).filter(
    (key: string): boolean => {
      return Boolean(key && key.trim());
    },
  );

  if (projectId && podEntityKeys.length > 0) {
    try {
      const podInventory: ListResult<InventoryItem> =
        await ModelAPI.getList<InventoryItem>({
          modelType: InventoryItem,
          query: {
            projectId,
            entityKey: new Includes(podEntityKeys.slice(0, MAX_ITEMS_PER_KIND)),
          } as Query<InventoryItem>,
          select: {
            _id: true,
            displayName: true,
            identifyingAttributes: true,
            descriptiveAttributes: true,
          },
          limit: MAX_ITEMS_PER_KIND,
          skip: 0,
          sort: {},
        });

      for (const item of podInventory.data || []) {
        const identifying: JSONObject = (item.identifyingAttributes ||
          {}) as JSONObject;
        const descriptive: JSONObject = (item.descriptiveAttributes ||
          {}) as JSONObject;
        const podName: string | undefined =
          readStringAttr(identifying, ["k8s.pod.name"]) ||
          item.displayName ||
          undefined;
        const clusterName: string | undefined =
          readStringAttr(identifying, ["k8s.cluster.name"]) ||
          readStringAttr(descriptive, ["k8s.cluster.name"]);
        const namespace: string | undefined =
          readStringAttr(identifying, ["k8s.namespace.name"]) ||
          readStringAttr(descriptive, ["k8s.namespace.name"]);

        if (!podName) {
          continue;
        }

        const existing: TracePodCue | undefined = cues.pods.find(
          (pod: TracePodCue): boolean => {
            return pod.podName === podName;
          },
        );

        if (existing) {
          existing.clusterName = existing.clusterName || clusterName;
          existing.namespace = existing.namespace || namespace;
          existing.inventoryId = existing.inventoryId || item._id?.toString();
        } else if (cues.pods.length < MAX_ITEMS_PER_KIND) {
          cues.pods.push({
            podName,
            clusterName,
            namespace,
            inventoryId: item._id?.toString(),
          });
        }
      }
    } catch {
      // Best-effort enrichment.
    }
  }

  const podNames: Array<string> = Array.from(
    new Set(
      cues.pods.map((pod: TracePodCue): string => {
        return pod.podName;
      }),
    ),
  );
  const hostNames: Array<string> = Array.from(new Set(cues.hosts));

  if (!projectId) {
    return { links: [], podNames, hostNames };
  }

  const links: Array<TraceInfrastructureLink> = [];
  const seenRoutes: Set<string> = new Set();

  const pushLink: (link: TraceInfrastructureLink) => void = (
    link: TraceInfrastructureLink,
  ): void => {
    const key: string = `${link.kind}:${link.route.toString()}`;
    if (seenRoutes.has(key)) {
      return;
    }
    seenRoutes.add(key);
    links.push(link);
  };

  // 1. Resolve Kubernetes Pods -> Pod Detail page (or Inventory fallback).
  const resolvePods: Promise<void> = (async (): Promise<void> => {
    if (cues.pods.length === 0) {
      return;
    }

    const clusterIdByIdentifier: Map<string, string> = new Map();
    let singleProjectClusterId: string | null = null;

    try {
      const clusterIdentifiers: Array<string> = Array.from(
        new Set(
          cues.pods
            .map((pod: TracePodCue): string | undefined => {
              return pod.clusterName;
            })
            .filter((name: string | undefined): name is string => {
              return Boolean(name);
            }),
        ),
      );

      if (clusterIdentifiers.length > 0) {
        const clusters: ListResult<KubernetesCluster> =
          await ModelAPI.getList<KubernetesCluster>({
            modelType: KubernetesCluster,
            query: {
              projectId,
              clusterIdentifier: new Includes(clusterIdentifiers),
            } as Query<KubernetesCluster>,
            select: { _id: true, clusterIdentifier: true },
            limit: clusterIdentifiers.length,
            skip: 0,
            sort: {},
          });

        for (const cluster of clusters.data || []) {
          if (cluster._id && cluster.clusterIdentifier) {
            clusterIdByIdentifier.set(
              cluster.clusterIdentifier,
              cluster._id.toString(),
            );
          }
        }
      }

      const needsFallbackCluster: boolean = cues.pods.some(
        (pod: TracePodCue): boolean => {
          return (
            !pod.clusterName || !clusterIdByIdentifier.has(pod.clusterName)
          );
        },
      );

      if (needsFallbackCluster) {
        const allClusters: ListResult<KubernetesCluster> =
          await ModelAPI.getList<KubernetesCluster>({
            modelType: KubernetesCluster,
            query: { projectId } as Query<KubernetesCluster>,
            select: { _id: true },
            limit: 2,
            skip: 0,
            sort: {},
          });

        if (allClusters.data && allClusters.data.length === 1) {
          singleProjectClusterId = allClusters.data[0]?._id?.toString() || null;
        }
      }
    } catch {
      // Best-effort lookup.
    }

    for (const pod of cues.pods) {
      const clusterId: string | null =
        (pod.clusterName && clusterIdByIdentifier.get(pod.clusterName)) ||
        singleProjectClusterId;

      if (clusterId) {
        pushLink({
          kind: "pod",
          name: pod.podName,
          subtitle: pod.namespace || pod.clusterName,
          route: RouteUtil.populateRouteParams(
            RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL]!,
            {
              modelId: new ObjectID(clusterId),
              subModelId: pod.podName,
            },
          ),
          attributeKeys: ["k8s.pod.name", "resource.k8s.pod.name"],
        });
      } else if (pod.inventoryId) {
        pushLink({
          kind: "pod",
          name: pod.podName,
          subtitle: pod.namespace || pod.clusterName,
          route: RouteUtil.populateRouteParams(
            RouteMap[PageMap.INVENTORY_VIEW]!,
            { modelId: new ObjectID(pod.inventoryId) },
          ),
          attributeKeys: ["k8s.pod.name", "resource.k8s.pod.name"],
        });
      }
    }
  })();

  // 2. Resolve Hosts -> Host Detail page.
  const resolveHosts: Promise<void> = (async (): Promise<void> => {
    if (hostNames.length === 0) {
      return;
    }

    try {
      const hosts: ListResult<Host> = await ModelAPI.getList<Host>({
        modelType: Host,
        query: {
          projectId,
          hostIdentifier: new Includes(hostNames),
        } as Query<Host>,
        select: { _id: true, hostIdentifier: true, name: true },
        limit: hostNames.length,
        skip: 0,
        sort: {},
      });

      for (const host of hosts.data || []) {
        if (!host._id) {
          continue;
        }

        pushLink({
          kind: "host",
          name: host.name || host.hostIdentifier || "",
          subtitle:
            host.name &&
            host.hostIdentifier &&
            host.name !== host.hostIdentifier
              ? host.hostIdentifier
              : undefined,
          route: RouteUtil.populateRouteParams(RouteMap[PageMap.HOST_VIEW]!, {
            modelId: new ObjectID(host._id.toString()),
          }),
          attributeKeys: ["host.name", "resource.host.name"],
        });
      }
    } catch {
      // Best-effort lookup.
    }
  })();

  // 3. Resolve Databases -> Database Server Detail page.
  const resolveDatabases: Promise<void> = (async (): Promise<void> => {
    if (cues.databases.length === 0) {
      return;
    }

    await Promise.all(
      cues.databases.map(async (db: TraceDatabaseCue): Promise<void> => {
        try {
          const endpoint: DatabaseEntityEndpoint | null =
            getDatabaseEntityEndpoint({
              "db.system.name": db.dbSystem,
              "server.address": db.serverAddress,
              ...(db.serverPort !== undefined
                ? { "server.port": db.serverPort }
                : {}),
            });

          if (!endpoint) {
            return;
          }

          const databaseServerId: string | null =
            await resolveDatabaseServerIdForEndpoint({ projectId, endpoint });

          if (!databaseServerId) {
            return;
          }

          pushLink({
            kind: "database",
            name: endpoint.endpoint,
            subtitle: db.dbSystem,
            route: RouteUtil.populateRouteParams(
              RouteMap[PageMap.DATABASE_SERVER_VIEW]!,
              { modelId: new ObjectID(databaseServerId) },
            ),
            attributeKeys: [
              "db.system",
              "db.system.name",
              "server.address",
              "net.peer.name",
            ],
          });
        } catch {
          // Best-effort lookup.
        }
      }),
    );
  })();

  await Promise.all([resolvePods, resolveHosts, resolveDatabases]);

  return { links, podNames, hostNames };
}
