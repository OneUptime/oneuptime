import {
  AgentKind,
  AgentVersionState,
  getAgentVersionState,
} from "../AgentVersion/AgentKind";
import {
  FleetCategory,
  FleetConnectionStatus,
  FleetItem,
  FleetTroubleshootKind,
  sortFleetItems,
} from "./FleetTypes";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import DataBiConnection from "Common/Models/DatabaseModels/DataBiConnection";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DeviceManagementConnection from "Common/Models/DatabaseModels/DeviceManagementConnection";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesAiAgent from "Common/Models/DatabaseModels/KubernetesAiAgent";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import LlmObservabilityConnection from "Common/Models/DatabaseModels/LlmObservabilityConnection";
import NetworkControllerConnection from "Common/Models/DatabaseModels/NetworkControllerConnection";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import ResourceAiAgent from "Common/Models/DatabaseModels/ResourceAiAgent";
import Runner, {
  RunnerConnectionStatus,
} from "Common/Models/DatabaseModels/Runner";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ProbeReportedVersionUtil, {
  ProbeReleaseComparison,
  ProbeReleaseStatus,
} from "Common/Types/Probe/ProbeReportedVersion";
import ProductKey from "Common/Types/Product/ProductKey";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import { AppVersion } from "Common/UI/Config";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { AgentVersionStatus } from "Common/Utils/AgentVersionUtil";

/*
 * Loads every connected runtime and connector in the current project for the
 * unified Fleet Console (#11670).
 *
 * Each product source is queried in parallel, and skipped when its product is
 * switched off on the server or the reader may not read what it lists. An
 * error drops only that source, and the page says that one is missing, so
 * operators always see every runtime they can read.
 */

const FLEET_SOURCE_LIMIT: number = 200;

const routeOf: (page: PageMap, modelId?: string | undefined) => Route = (
  page: PageMap,
  modelId?: string | undefined,
): Route => {
  return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
    modelId: modelId,
  });
};

function toDate(value: Date | string | null | undefined): Date | null {
  if (!value) {
    return null;
  }

  const parsed: Date = value instanceof Date ? value : new Date(value);
  return Number.isFinite(parsed.getTime()) ? parsed : null;
}

function collectorStatusOf(status: string | undefined): FleetConnectionStatus {
  return status === "connected"
    ? FleetConnectionStatus.Connected
    : FleetConnectionStatus.Disconnected;
}

function connectorStatusOf(data: {
  isEnabled?: boolean | undefined;
  lastError?: string | null | undefined;
}): FleetConnectionStatus {
  if (data.isEnabled === false) {
    return FleetConnectionStatus.Paused;
  }

  if (data.lastError && data.lastError.trim().length > 0) {
    return FleetConnectionStatus.Error;
  }

  return FleetConnectionStatus.Connected;
}

function versionStateOf(
  kind: AgentKind,
  version: string | null | undefined,
  serverVersion: string,
): { isOutdated: boolean; latestVersion: string | null } {
  if (!version) {
    return { isOutdated: false, latestVersion: null };
  }

  const state: AgentVersionState = getAgentVersionState({
    kind: kind,
    agentVersion: version,
    serverVersion: serverVersion,
  });

  return {
    isOutdated: state.status === AgentVersionStatus.Outdated,
    latestVersion: state.latestVersion,
  };
}

function resourceAiAgentRoute(agent: ResourceAiAgent): Route {
  const resourceId: string | undefined = agent.resourceId?.toString();

  if (!resourceId) {
    return routeOf(PageMap.INVENTORY_FLEET);
  }

  switch (agent.resourceType) {
    case AiResourceType.Host:
      return routeOf(PageMap.HOST_VIEW_AI_AGENT, resourceId);
    case AiResourceType.DockerHost:
      return routeOf(PageMap.DOCKER_HOST_VIEW_AI_AGENT, resourceId);
    case AiResourceType.PodmanHost:
      return routeOf(PageMap.PODMAN_HOST_VIEW_AI_AGENT, resourceId);
    case AiResourceType.DockerSwarmCluster:
      return routeOf(PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_AGENT, resourceId);
    case AiResourceType.ProxmoxCluster:
      return routeOf(PageMap.PROXMOX_CLUSTER_VIEW_AI_AGENT, resourceId);
    case AiResourceType.VMwareVCenter:
      return routeOf(PageMap.VMWARE_VCENTER_VIEW_AI_AGENT, resourceId);
    case AiResourceType.CephCluster:
      return routeOf(PageMap.CEPH_CLUSTER_VIEW_AI_AGENT, resourceId);
    case AiResourceType.DatabaseServer:
      return routeOf(PageMap.DATABASE_SERVER_VIEW_AI_AGENT, resourceId);
    case AiResourceType.OpenStackCloud:
      return routeOf(PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT, resourceId);
    case AiResourceType.XcpNgPool:
      return routeOf(PageMap.XCP_NG_POOL_VIEW_AI_AGENT, resourceId);
    case AiResourceType.AwsAccount:
    case AiResourceType.AzureSubscription:
    case AiResourceType.GoogleCloudProject:
      return routeOf(PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT, resourceId);
    default:
      return routeOf(PageMap.INVENTORY_FLEET);
  }
}

export interface FleetLoadResult {
  items: Array<FleetItem>;
  hadPartialFailure: boolean;
}

export function hasDatabaseServerCollector(
  row: Pick<
    DatabaseServer,
    "otelCollectorStatus" | "agentVersion" | "collectorLastSeenAt"
  >,
): boolean {
  return Boolean(
    row.otelCollectorStatus || row.agentVersion || row.collectorLastSeenAt,
  );
}

export async function loadProjectFleet(data: {
  projectId: ObjectID;
  offProducts: ReadonlyArray<ProductKey>;
  serverVersion?: string | undefined;
}): Promise<FleetLoadResult> {
  const serverVersion: string = data.serverVersion ?? AppVersion;
  const isEnabled: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    return !data.offProducts.includes(product);
  };

  /*
   * Whether the reader may read what a source lists. Until their permissions
   * have landed, the source is asked for.
   */
  const hasPermissions: boolean = PermissionGate.hasPermissionSnapshot();
  const mayRead: (modelType: { new (): BaseModel }) => boolean = (modelType: {
    new (): BaseModel;
  }): boolean => {
    return (
      !hasPermissions ||
      PermissionGate.check(new modelType(), ModelAction.Read).isAllowed
    );
  };

  let hadPartialFailure: boolean = false;

  const safeFetch: (
    enabled: boolean,
    loader: () => Promise<Array<FleetItem>>,
  ) => Promise<Array<FleetItem>> = async (
    enabled: boolean,
    loader: () => Promise<Array<FleetItem>>,
  ): Promise<Array<FleetItem>> => {
    if (!enabled) {
      return [];
    }

    try {
      return await loader();
    } catch {
      hadPartialFailure = true;
      return [];
    }
  };

  const batches: Array<Array<FleetItem>> = await Promise.all([
    // 1. OpAMP / OTel Host Collectors
    safeFetch(
      isEnabled(ProductKey.Hosts) && mayRead(Host),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<Host> = await ModelAPI.getList<Host>({
          modelType: Host,
          query: { projectId: data.projectId, isArchived: false },
          select: {
            _id: true,
            name: true,
            hostIdentifier: true,
            otelCollectorStatus: true,
            agentVersion: true,
            lastSeenAt: true,
          },
          limit: FLEET_SOURCE_LIMIT,
          skip: 0,
          sort: {},
        });

        return result.data
          .filter((row: Host): boolean => {
            return Boolean(row._id);
          })
          .map((row: Host): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.HostCollector, version, serverVersion);

            return {
              id: `host:${id}`,
              recordId: id,
              name: row.name || row.hostIdentifier || id,
              typeLabel: translationKey("Host Collector"),
              category: FleetCategory.HostCollector,
              icon: IconProp.ServerStack,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.HostCollector,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.HOST_VIEW, id),
              setupGuideRoute: routeOf(PageMap.HOST_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 2. Kubernetes Agents
    safeFetch(
      isEnabled(ProductKey.Kubernetes) && mayRead(KubernetesCluster),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<KubernetesCluster> =
          await ModelAPI.getList<KubernetesCluster>({
            modelType: KubernetesCluster,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              clusterIdentifier: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: KubernetesCluster): boolean => {
            return Boolean(row._id);
          })
          .map((row: KubernetesCluster): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(
              AgentKind.KubernetesAgent,
              version,
              serverVersion,
            );

            return {
              id: `k8s:${id}`,
              recordId: id,
              name: row.name || row.clusterIdentifier || id,
              typeLabel: translationKey("Kubernetes Agent"),
              category: FleetCategory.KubernetesAgent,
              icon: IconProp.Kubernetes,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.KubernetesAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.KUBERNETES_CLUSTER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.KUBERNETES_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 3. Docker Hosts
    safeFetch(
      isEnabled(ProductKey.Docker) && mayRead(DockerHost),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<DockerHost> =
          await ModelAPI.getList<DockerHost>({
            modelType: DockerHost,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              hostIdentifier: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: DockerHost): boolean => {
            return Boolean(row._id);
          })
          .map((row: DockerHost): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.DockerAgent, version, serverVersion);

            return {
              id: `docker:${id}`,
              recordId: id,
              name: row.name || row.hostIdentifier || id,
              typeLabel: translationKey("Docker Agent"),
              category: FleetCategory.ContainerAgent,
              icon: IconProp.Docker,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.DockerAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.DOCKER_HOST_VIEW, id),
              setupGuideRoute: routeOf(PageMap.DOCKER_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 4. Podman Hosts
    safeFetch(
      isEnabled(ProductKey.Podman) && mayRead(PodmanHost),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<PodmanHost> =
          await ModelAPI.getList<PodmanHost>({
            modelType: PodmanHost,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              hostIdentifier: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: PodmanHost): boolean => {
            return Boolean(row._id);
          })
          .map((row: PodmanHost): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.PodmanAgent, version, serverVersion);

            return {
              id: `podman:${id}`,
              recordId: id,
              name: row.name || row.hostIdentifier || id,
              typeLabel: translationKey("Podman Agent"),
              category: FleetCategory.ContainerAgent,
              icon: IconProp.Cube,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.PodmanAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.PODMAN_HOST_VIEW, id),
              setupGuideRoute: routeOf(PageMap.PODMAN_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 5. Docker Swarm Clusters
    safeFetch(
      isEnabled(ProductKey.DockerSwarm) && mayRead(DockerSwarmCluster),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<DockerSwarmCluster> =
          await ModelAPI.getList<DockerSwarmCluster>({
            modelType: DockerSwarmCluster,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: DockerSwarmCluster): boolean => {
            return Boolean(row._id);
          })
          .map((row: DockerSwarmCluster): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(
              AgentKind.DockerSwarmAgent,
              version,
              serverVersion,
            );

            return {
              id: `swarm:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Docker Swarm Agent"),
              category: FleetCategory.ContainerAgent,
              icon: IconProp.DockerSwarm,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.DockerSwarmAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.DOCKER_SWARM_CLUSTER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.DOCKER_SWARM_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 6. Proxmox Clusters
    safeFetch(
      isEnabled(ProductKey.Proxmox) && mayRead(ProxmoxCluster),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<ProxmoxCluster> =
          await ModelAPI.getList<ProxmoxCluster>({
            modelType: ProxmoxCluster,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: ProxmoxCluster): boolean => {
            return Boolean(row._id);
          })
          .map((row: ProxmoxCluster): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.ProxmoxAgent, version, serverVersion);

            return {
              id: `proxmox:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Proxmox Agent"),
              category: FleetCategory.VirtualizationAgent,
              icon: IconProp.ServerStack,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.ProxmoxAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.PROXMOX_CLUSTER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.PROXMOX_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 7. VMware vCenters
    safeFetch(
      isEnabled(ProductKey.VMware) && mayRead(VMwareVCenter),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<VMwareVCenter> =
          await ModelAPI.getList<VMwareVCenter>({
            modelType: VMwareVCenter,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: VMwareVCenter): boolean => {
            return Boolean(row._id);
          })
          .map((row: VMwareVCenter): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.VMwareAgent, version, serverVersion);

            return {
              id: `vmware:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("VMware Agent"),
              category: FleetCategory.VirtualizationAgent,
              icon: IconProp.Server,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.VMwareAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.VMWARE_VCENTER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.VMWARE_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 8. XCP-ng Pools
    safeFetch(
      isEnabled(ProductKey.XcpNg) && mayRead(XcpNgPool),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<XcpNgPool> = await ModelAPI.getList<XcpNgPool>(
          {
            modelType: XcpNgPool,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          },
        );

        return result.data
          .filter((row: XcpNgPool): boolean => {
            return Boolean(row._id);
          })
          .map((row: XcpNgPool): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.XcpNgAgent, version, serverVersion);

            return {
              id: `xcpng:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("XCP-ng Agent"),
              category: FleetCategory.VirtualizationAgent,
              icon: IconProp.Cube,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.XcpNgAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.XCP_NG_POOL_VIEW, id),
              setupGuideRoute: routeOf(PageMap.XCP_NG_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 9. OpenStack Clouds
    safeFetch(
      isEnabled(ProductKey.OpenStack) && mayRead(OpenStackCloud),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<OpenStackCloud> =
          await ModelAPI.getList<OpenStackCloud>({
            modelType: OpenStackCloud,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: OpenStackCloud): boolean => {
            return Boolean(row._id);
          })
          .map((row: OpenStackCloud): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(
              AgentKind.OpenStackAgent,
              version,
              serverVersion,
            );

            return {
              id: `openstack:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("OpenStack Agent"),
              category: FleetCategory.VirtualizationAgent,
              icon: IconProp.Cloud,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.OpenStackAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.OPENSTACK_CLOUD_VIEW, id),
              setupGuideRoute: routeOf(PageMap.OPENSTACK_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 10. Ceph Clusters
    safeFetch(
      isEnabled(ProductKey.Ceph) && mayRead(CephCluster),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<CephCluster> =
          await ModelAPI.getList<CephCluster>({
            modelType: CephCluster,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: CephCluster): boolean => {
            return Boolean(row._id);
          })
          .map((row: CephCluster): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.CephAgent, version, serverVersion);

            return {
              id: `ceph:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Ceph Agent"),
              category: FleetCategory.StorageAndDatabaseAgent,
              icon: IconProp.Database,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.CephAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.CEPH_CLUSTER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.CEPH_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 11. Storage Arrays
    safeFetch(
      isEnabled(ProductKey.StorageArrays) && mayRead(StorageArray),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<StorageArray> =
          await ModelAPI.getList<StorageArray>({
            modelType: StorageArray,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: StorageArray): boolean => {
            return Boolean(row._id);
          })
          .map((row: StorageArray): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(
              AgentKind.StorageArrayAgent,
              version,
              serverVersion,
            );

            return {
              id: `storage:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Storage Array Agent"),
              category: FleetCategory.StorageAndDatabaseAgent,
              icon: IconProp.ServerStack,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.StorageArrayAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastSeenAt),
              resourceRoute: routeOf(PageMap.STORAGE_ARRAY_VIEW, id),
              setupGuideRoute: routeOf(PageMap.STORAGE_ARRAYS_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 12. Database Servers
    safeFetch(
      isEnabled(ProductKey.Databases) && mayRead(DatabaseServer),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<DatabaseServer> =
          await ModelAPI.getList<DatabaseServer>({
            modelType: DatabaseServer,
            query: { projectId: data.projectId, isArchived: false },
            select: {
              _id: true,
              name: true,
              otelCollectorStatus: true,
              agentVersion: true,
              collectorLastSeenAt: true,
              lastSeenAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: DatabaseServer): boolean => {
            return Boolean(row._id) && hasDatabaseServerCollector(row);
          })
          .map((row: DatabaseServer): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.DatabaseAgent, version, serverVersion);

            return {
              id: `database:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Database Agent"),
              category: FleetCategory.StorageAndDatabaseAgent,
              icon: IconProp.Database,
              status: collectorStatusOf(row.otelCollectorStatus),
              version: version,
              agentKind: AgentKind.DatabaseAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.collectorLastSeenAt || row.lastSeenAt),
              resourceRoute: routeOf(PageMap.DATABASE_SERVER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.DATABASE_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.Collector,
            };
          });
      },
    ),

    // 13. Resource AI Agents
    safeFetch(mayRead(ResourceAiAgent), async (): Promise<Array<FleetItem>> => {
      const result: ListResult<ResourceAiAgent> =
        await ModelAPI.getList<ResourceAiAgent>({
          modelType: ResourceAiAgent,
          query: { projectId: data.projectId },
          select: {
            _id: true,
            resourceType: true,
            resourceId: true,
            resourceIdentifier: true,
            connectionStatus: true,
            agentVersion: true,
            lastAliveAt: true,
          },
          limit: FLEET_SOURCE_LIMIT,
          skip: 0,
          sort: {},
        });

      return result.data
        .filter((row: ResourceAiAgent): boolean => {
          return Boolean(row._id);
        })
        .map((row: ResourceAiAgent): FleetItem => {
          const id: string = row._id!.toString();
          const version: string | null = row.agentVersion || null;
          const vState: { isOutdated: boolean; latestVersion: string | null } =
            versionStateOf(AgentKind.ResourceAiAgent, version, serverVersion);
          const isConnected: boolean = row.connectionStatus === "connected";

          return {
            id: `ai-agent:${id}`,
            recordId: id,
            name: row.resourceIdentifier || id,
            typeLabel: translationKey("AI Agent"),
            category: FleetCategory.ResourceAiAgent,
            icon: IconProp.Sparkles,
            status: isConnected
              ? FleetConnectionStatus.Connected
              : FleetConnectionStatus.Disconnected,
            version: version,
            agentKind: AgentKind.ResourceAiAgent,
            isOutdated: vState.isOutdated,
            latestVersion: vState.latestVersion,
            lastSeenAt: toDate(row.lastAliveAt),
            resourceRoute: resourceAiAgentRoute(row),
            troubleshootKind: FleetTroubleshootKind.AiAgent,
          };
        });
    }),

    // 14. Kubernetes AI Agents
    safeFetch(
      isEnabled(ProductKey.Kubernetes) && mayRead(KubernetesAiAgent),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<KubernetesAiAgent> =
          await ModelAPI.getList<KubernetesAiAgent>({
            modelType: KubernetesAiAgent,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              kubernetesClusterId: true,
              kubernetesCluster: { name: true },
              connectionStatus: true,
              agentVersion: true,
              lastAliveAt: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: KubernetesAiAgent): boolean => {
            return Boolean(row._id);
          })
          .map((row: KubernetesAiAgent): FleetItem => {
            const id: string = row._id!.toString();
            const clusterId: string | undefined =
              row.kubernetesClusterId?.toString();
            const version: string | null = row.agentVersion || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(
              AgentKind.ResourceAiAgent,
              version,
              serverVersion,
            );
            const isConnected: boolean = row.connectionStatus === "connected";

            return {
              id: `k8s-ai-agent:${id}`,
              recordId: id,
              name: row.kubernetesCluster?.name || clusterId || id,
              typeLabel: translationKey("Kubernetes AI Agent"),
              category: FleetCategory.ResourceAiAgent,
              icon: IconProp.Sparkles,
              status: isConnected
                ? FleetConnectionStatus.Connected
                : FleetConnectionStatus.Disconnected,
              version: version,
              agentKind: AgentKind.ResourceAiAgent,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastAliveAt),
              resourceRoute: clusterId
                ? routeOf(PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT, clusterId)
                : routeOf(PageMap.KUBERNETES_CLUSTERS),
              setupGuideRoute: routeOf(PageMap.KUBERNETES_DOCUMENTATION),
              troubleshootKind: FleetTroubleshootKind.AiAgent,
            };
          });
      },
    ),

    // 15. Custom Probes
    safeFetch(
      isEnabled(ProductKey.Monitors) && mayRead(Probe),
      async (): Promise<Array<FleetItem>> => {
        const canReadReportedVersion: boolean = PermissionGate.canReadColumn(
          new Probe(),
          "reportedVersion",
        );
        const result: ListResult<Probe> = await ModelAPI.getList<Probe>({
          modelType: Probe,
          query: { projectId: data.projectId },
          select: {
            _id: true,
            name: true,
            connectionStatus: true,
            ...(canReadReportedVersion ? { reportedVersion: true } : {}),
            lastAlive: true,
          },
          limit: FLEET_SOURCE_LIMIT,
          skip: 0,
          sort: {},
        });

        return result.data
          .filter((row: Probe): boolean => {
            return Boolean(row._id);
          })
          .map((row: Probe): FleetItem => {
            const id: string = row._id!.toString();
            // Nothing is said of a version that the reader may not read.
            const release: ProbeReleaseComparison | null =
              canReadReportedVersion
                ? ProbeReportedVersionUtil.getReleaseStatus({
                    isGlobalProbe: false,
                    reportedVersion: row.reportedVersion || null,
                    lastAlive: row.lastAlive || null,
                    serverVersion: serverVersion,
                  })
                : null;
            const isConnected: boolean =
              row.connectionStatus === ProbeConnectionStatus.Connected;

            return {
              id: `probe:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Custom Probe"),
              category: FleetCategory.Probe,
              icon: IconProp.Signal,
              status: isConnected
                ? FleetConnectionStatus.Connected
                : FleetConnectionStatus.Disconnected,
              version: row.reportedVersion || null,
              probeRecord: canReadReportedVersion ? row : undefined,
              isOutdated: release?.status === ProbeReleaseStatus.Outdated,
              latestVersion:
                release?.status === ProbeReleaseStatus.Outdated
                  ? release.serverRelease
                  : null,
              lastSeenAt: toDate(row.lastAlive),
              resourceRoute: routeOf(PageMap.MONITORS_SETTINGS_PROBE_VIEW, id),
              setupGuideRoute: routeOf(PageMap.MONITORS_SETTINGS_PROBES),
              troubleshootKind: FleetTroubleshootKind.Probe,
            };
          });
      },
    ),

    // 16. Project Runners
    safeFetch(
      isEnabled(ProductKey.Runbooks) && mayRead(Runner),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<Runner> = await ModelAPI.getList<Runner>({
          modelType: Runner,
          query: { projectId: data.projectId, isGlobalRunner: false },
          select: {
            _id: true,
            name: true,
            connectionStatus: true,
            agentVersion: true,
            lastAlive: true,
            isGlobalRunner: true,
          },
          limit: FLEET_SOURCE_LIMIT,
          skip: 0,
          sort: {},
        });

        return result.data
          .filter((row: Runner): boolean => {
            return Boolean(row._id);
          })
          .map((row: Runner): FleetItem => {
            const id: string = row._id!.toString();
            const version: string | null = row.agentVersion?.toString() || null;
            const vState: {
              isOutdated: boolean;
              latestVersion: string | null;
            } = versionStateOf(AgentKind.Runner, version, serverVersion);
            const isConnected: boolean =
              row.connectionStatus === RunnerConnectionStatus.Connected;

            return {
              id: `runner:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Runner"),
              category: FleetCategory.Runner,
              icon: IconProp.Terminal,
              status: isConnected
                ? FleetConnectionStatus.Connected
                : FleetConnectionStatus.Disconnected,
              version: version,
              agentKind: AgentKind.Runner,
              isOutdated: vState.isOutdated,
              latestVersion: vState.latestVersion,
              lastSeenAt: toDate(row.lastAlive),
              resourceRoute: routeOf(PageMap.RUNBOOKS_RUNNER_VIEW, id),
              setupGuideRoute: routeOf(PageMap.RUNBOOKS_RUNNERS),
              troubleshootKind: FleetTroubleshootKind.Runner,
            };
          });
      },
    ),

    // 17. Cloud Connections
    safeFetch(
      isEnabled(ProductKey.Cloud) && mayRead(CloudConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<CloudConnection> =
          await ModelAPI.getList<CloudConnection>({
            modelType: CloudConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSuccessfulPullAt: true,
              lastPulledAt: true,
              lastError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: CloudConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: CloudConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `cloud:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Cloud Connection"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.Cloud,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastError,
              }),
              statusDetail: row.lastError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSuccessfulPullAt || row.lastPulledAt),
              resourceRoute: routeOf(PageMap.CLOUD_CONNECT),
              setupGuideRoute: routeOf(PageMap.CLOUD_CONNECT),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),

    // 18. Security Event Connections
    safeFetch(
      isEnabled(ProductKey.SecurityEvents) && mayRead(SecurityEventConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<SecurityEventConnection> =
          await ModelAPI.getList<SecurityEventConnection>({
            modelType: SecurityEventConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSuccessfulPollAt: true,
              lastPolledAt: true,
              lastError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: SecurityEventConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: SecurityEventConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `security:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Security Connector"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.ShieldCheck,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastError,
              }),
              statusDetail: row.lastError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSuccessfulPollAt || row.lastPolledAt),
              resourceRoute: routeOf(PageMap.SECURITY_EVENTS_CONNECTIONS),
              setupGuideRoute: routeOf(PageMap.SECURITY_EVENTS_CONNECTIONS),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),

    // 19. Data BI Connections
    safeFetch(
      isEnabled(ProductKey.DataObservability) && mayRead(DataBiConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<DataBiConnection> =
          await ModelAPI.getList<DataBiConnection>({
            modelType: DataBiConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSyncedAt: true,
              lastSyncError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: DataBiConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: DataBiConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `data-bi:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Data BI Connector"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.ChartBar,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastSyncError,
              }),
              statusDetail: row.lastSyncError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSyncedAt),
              resourceRoute: routeOf(PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS),
              setupGuideRoute: routeOf(
                PageMap.DATA_OBSERVABILITY_DOCUMENTATION,
              ),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),

    // 20. Device Management Connections (MDM)
    safeFetch(
      isEnabled(ProductKey.Inventory) && mayRead(DeviceManagementConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<DeviceManagementConnection> =
          await ModelAPI.getList<DeviceManagementConnection>({
            modelType: DeviceManagementConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSuccessfulPullAt: true,
              lastPulledAt: true,
              lastError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: DeviceManagementConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: DeviceManagementConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `mdm:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Device Management"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.DevicePhoneMobile,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastError,
              }),
              statusDetail: row.lastError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSuccessfulPullAt || row.lastPulledAt),
              resourceRoute: routeOf(PageMap.INVENTORY_MANAGED_DEVICES),
              setupGuideRoute: routeOf(PageMap.INVENTORY_MANAGED_DEVICES),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),

    // 21. Network Controller Connections
    safeFetch(
      isEnabled(ProductKey.Network) && mayRead(NetworkControllerConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<NetworkControllerConnection> =
          await ModelAPI.getList<NetworkControllerConnection>({
            modelType: NetworkControllerConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSuccessfulPullAt: true,
              lastPulledAt: true,
              lastError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: NetworkControllerConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: NetworkControllerConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `net-ctrl:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("Network Controller"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.Wifi,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastError,
              }),
              statusDetail: row.lastError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSuccessfulPullAt || row.lastPulledAt),
              resourceRoute: routeOf(PageMap.NETWORK_DEVICE_DISCOVERY),
              setupGuideRoute: routeOf(PageMap.NETWORK_DEVICE_DISCOVERY),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),

    // 22. LLM Observability Connections
    safeFetch(
      isEnabled(ProductKey.Llm) && mayRead(LlmObservabilityConnection),
      async (): Promise<Array<FleetItem>> => {
        const result: ListResult<LlmObservabilityConnection> =
          await ModelAPI.getList<LlmObservabilityConnection>({
            modelType: LlmObservabilityConnection,
            query: { projectId: data.projectId },
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              lastSuccessfulPullAt: true,
              lastPulledAt: true,
              lastError: true,
            },
            limit: FLEET_SOURCE_LIMIT,
            skip: 0,
            sort: {},
          });

        return result.data
          .filter((row: LlmObservabilityConnection): boolean => {
            return Boolean(row._id);
          })
          .map((row: LlmObservabilityConnection): FleetItem => {
            const id: string = row._id!.toString();

            return {
              id: `llm:${id}`,
              recordId: id,
              name: row.name || id,
              typeLabel: translationKey("LLM Connector"),
              category: FleetCategory.CloudAndConnector,
              icon: IconProp.Sparkles,
              status: connectorStatusOf({
                isEnabled: row.isEnabled,
                lastError: row.lastError,
              }),
              statusDetail: row.lastError?.trim() || undefined,
              isOutdated: false,
              lastSeenAt: toDate(row.lastSuccessfulPullAt || row.lastPulledAt),
              resourceRoute: routeOf(PageMap.LLM_CONNECT),
              setupGuideRoute: routeOf(PageMap.LLM_CONNECT),
              troubleshootKind: FleetTroubleshootKind.Connection,
            };
          });
      },
    ),
  ]);

  return {
    items: sortFleetItems(batches.flat()),
    hadPartialFailure: hadPartialFailure,
  };
}
