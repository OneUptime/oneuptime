import {
  AgentKind,
  AgentVersionState,
  getAgentVersionState,
} from "../AgentVersion/AgentKind";
import type { AgentUpgradeGuideContext } from "../AgentVersion/AgentUpgradeGuides";
import {
  FleetConnectionStatus,
  FleetItem,
  FleetKind,
  sortFleetItems,
} from "./FleetTypes";
import { isKubernetesAgentRunnerRow } from "../../Pages/Kubernetes/Utils/KubernetesAgentRunner";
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
import Monitor from "Common/Models/DatabaseModels/Monitor";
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
import StorageArrayConnection from "Common/Models/DatabaseModels/StorageArrayConnection";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgConnection from "Common/Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import Route from "Common/Types/API/Route";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import OneUptimeDate from "Common/Types/Date";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import OpenStackCollectionMethod from "Common/Types/OpenStack/OpenStackCollectionMethod";
import ProbeReportedVersionUtil, {
  ProbeReleaseComparison,
  ProbeReleaseStatus,
} from "Common/Types/Probe/ProbeReportedVersion";
import ProductKey from "Common/Types/Product/ProductKey";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import StorageArrayProbeCollectors from "Common/Types/StorageArray/Collection/StorageArrayProbeCollectors";
import VMwareCollectionMethod from "Common/Types/VMware/VMwareCollectionMethod";
import XcpNgCollectionMethod from "Common/Types/XcpNg/XcpNgCollectionMethod";
import { AppVersion } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import EveryPage from "Common/UI/Utils/EveryPage";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { AgentVersionStatus } from "Common/Utils/AgentVersionUtil";
import HostOperatingSystem from "Common/Utils/Host/HostOperatingSystem";

/*
 * EVERY AGENT, PROBE, RUNNER AND CONNECTION OF A PROJECT, for Inventory >
 * Fleet (#11670, #11262).
 *
 * Each kind of record is a source of its own. All are read at once, and each
 * to its last page (EveryPage): Fleet used to stop at the first 200 of a kind,
 * in no order, so a project with more had wrong figures at the top and could
 * miss the very agent that was down.
 *
 * A source is skipped when its product is off on this server or the reader may
 * not read its records, and one that fails is named, so the page can say what
 * is missing.
 *
 * What is NOT here has no agent, probe or connection of OneUptime's: services,
 * browser and mobile apps, serverless functions and IoT devices send with an
 * SDK or exporter of their owner's; a device a device manager looks after is
 * under Managed Devices.
 */

/*
 * A Server / VM monitor's agent reports about every 30 seconds, and its report
 * is written down at most every two minutes (ou-monitor's heartbeat_state.rs).
 * OneUptime takes it for silent after three minutes; what is written down can
 * be two minutes older than what arrived.
 */
export const INFRASTRUCTURE_AGENT_SILENT_AFTER_MINUTES: number = 5;

export interface FleetLoadResult {
  items: Array<FleetItem>;
  /*
   * What could not be loaded: the English plural name of each kind of record
   * ("Hosts"), which the page puts in the reader's language.
   */
  failed: Array<string>;
  // Why, when not one kind could be loaded: a sentence for the reader.
  error: string | null;
}

// One kind of record that holds agents, probes, Runners or connections.
interface FleetSource {
  // The product it belongs to; one without a product is always read.
  product?: ProductKey | undefined;
  modelType: { new (): BaseModel };
  load: (context: FleetLoadContext) => Promise<Array<FleetItem>>;
}

interface FleetLoadContext {
  projectId: ObjectID;
  serverVersion: string;
  now: Date;
}

type FleetRow = Omit<FleetItem, "id">;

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

/*
 * Whether a column is asked for. The server refuses a whole list for one
 * column its reader may not read, so such a column is left out. Until their
 * permissions have landed every column is asked for, but the ones known to be
 * kept from some who may read the record.
 */
function isColumnAskedFor(
  modelType: { new (): BaseModel },
  column: string,
  restrictedColumns: ReadonlyArray<string>,
): boolean {
  return (
    PermissionGate.canReadColumn(new modelType(), column) ||
    (!PermissionGate.hasPermissionSnapshot() &&
      !restrictedColumns.includes(column))
  );
}

function source<T extends BaseModel>(data: {
  product?: ProductKey | undefined;
  modelType: { new (): T };
  // Beside the project's own.
  query?: Record<string, unknown> | undefined;
  select: Record<string, unknown>;
  // The columns of `select` that some who may read the record may not.
  restrictedColumns?: ReadonlyArray<string> | undefined;
  // Null for a record that has no agent or connection of its own.
  toRow: (record: T, id: string, context: FleetLoadContext) => FleetRow | null;
}): FleetSource {
  return {
    product: data.product,
    modelType: data.modelType,
    load: async (context: FleetLoadContext): Promise<Array<FleetItem>> => {
      const records: Array<T> = await EveryPage.read<T>({
        modelType: data.modelType,
        query: {
          projectId: context.projectId,
          ...(data.query || {}),
        } as unknown as Query<T>,
        select: Object.fromEntries(
          Object.entries(data.select).filter(
            ([column]: [string, unknown]): boolean => {
              return isColumnAskedFor(
                data.modelType,
                column,
                data.restrictedColumns || [],
              );
            },
          ),
        ) as unknown as Select<T>,
      });

      const items: Array<FleetItem> = [];

      for (const record of records) {
        const id: string | undefined = record._id?.toString();
        const row: FleetRow | null = id
          ? data.toRow(record, id, context)
          : null;

        if (row) {
          items.push({ ...row, id: `${row.kind}:${id}` });
        }
      }

      return items;
    },
  };
}

// ---- Agents that send telemetry.

function collectorStatusOf(
  status: string | null | undefined,
): FleetConnectionStatus {
  return status === "connected"
    ? FleetConnectionStatus.Connected
    : FleetConnectionStatus.Disconnected;
}

// An agent's version, and whether there is a newer one than it.
function versionOf(
  kind: AgentKind,
  version: string | null | undefined,
  serverVersion: string,
): Pick<FleetRow, "version" | "agentKind" | "isOutdated" | "latestVersion"> {
  const state: AgentVersionState | null = version
    ? getAgentVersionState({
        kind: kind,
        agentVersion: version,
        serverVersion: serverVersion,
      })
    : null;

  return {
    version: version || null,
    agentKind: kind,
    isOutdated: state?.status === AgentVersionStatus.Outdated,
    latestVersion: state?.latestVersion || null,
  };
}

// What every resource an agent reports for says of that agent.
interface CollectedRecord extends BaseModel {
  name?: string | undefined;
  otelCollectorStatus?: string | undefined;
  agentVersion?: string | undefined;
  lastSeenAt?: Date | undefined;
}

const COLLECTED_SELECT: Readonly<Record<string, unknown>> = {
  name: true,
  otelCollectorStatus: true,
  agentVersion: true,
  lastSeenAt: true,
};

function collectedRow(
  record: CollectedRecord,
  id: string,
  context: FleetLoadContext,
  data: {
    kind: FleetKind;
    agentKind: AgentKind;
    name?: string | undefined;
    page: PageMap;
    guidePage: PageMap;
    lastSeenAt?: Date | string | null | undefined;
    upgradeGuideContext?: AgentUpgradeGuideContext | undefined;
  },
): FleetRow {
  return {
    ...versionOf(data.agentKind, record.agentVersion, context.serverVersion),
    kind: data.kind,
    name: record.name || data.name || id,
    status: collectorStatusOf(record.otelCollectorStatus),
    lastSeenAt: toDate(data.lastSeenAt || record.lastSeenAt),
    upgradeGuideContext: data.upgradeGuideContext,
    resourceRoute: routeOf(data.page, id),
    setupGuideRoute: routeOf(data.guidePage, id),
  };
}

// A source whose every record is one agent's.
function agentSource<T extends CollectedRecord>(data: {
  product: ProductKey;
  modelType: { new (): T };
  kind: FleetKind;
  agentKind: AgentKind;
  page: PageMap;
  guidePage: PageMap;
  // The column that names a record nobody has named, if there is one.
  identifier?: string | undefined;
}): FleetSource {
  return source<T>({
    product: data.product,
    modelType: data.modelType,
    query: { isArchived: false },
    select: {
      ...COLLECTED_SELECT,
      ...(data.identifier ? { [data.identifier]: true } : {}),
    },
    toRow: (record: T, id: string, context: FleetLoadContext): FleetRow => {
      return collectedRow(record, id, context, {
        kind: data.kind,
        agentKind: data.agentKind,
        name: data.identifier
          ? ((record as unknown as Record<string, unknown>)[data.identifier] as
              | string
              | undefined)
          : undefined,
        page: data.page,
        guidePage: data.guidePage,
      });
    },
  });
}

/*
 * Whether an agent reads a database. One that OneUptime only knows from the
 * calls to it in traces has none, and is not part of the fleet.
 */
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

// ---- What a probe reads, with nothing installed.

function readByProbeRow(data: {
  kind: FleetKind;
  name: string;
  // HostCollectionStatus and its siblings: they share these words.
  collectionStatus: string | null | undefined;
  collectionError: string | null | undefined;
  // For a resource: whether its data still arrives.
  isReporting?: boolean | undefined;
  lastSeenAt: Date | string | null | undefined;
  route: Route;
  guideRoute?: Route | undefined;
}): FleetRow {
  const error: string | undefined = data.collectionError?.trim() || undefined;
  let status: FleetConnectionStatus = FleetConnectionStatus.Disconnected;

  switch (data.collectionStatus) {
    case "Failed":
    case "AuthFailed":
    case "UntrustedIdentity":
      status = FleetConnectionStatus.Error;
      break;
    case "Paused":
      status = FleetConnectionStatus.Paused;
      break;
    case "Succeeded":
    case "PartiallySucceeded":
      status =
        data.isReporting === false
          ? FleetConnectionStatus.Disconnected
          : FleetConnectionStatus.Connected;
      break;
    default:
      // Not read yet with these settings: connected if it still reports.
      status = data.isReporting
        ? FleetConnectionStatus.Connected
        : FleetConnectionStatus.Disconnected;
      break;
  }

  return {
    kind: data.kind,
    name: data.name,
    status: status,
    statusDetail: status === FleetConnectionStatus.Error ? error : undefined,
    isOutdated: false,
    lastSeenAt: toDate(data.lastSeenAt),
    resourceRoute: data.route,
    setupGuideRoute: data.guideRoute,
  };
}

// ---- Connections OneUptime itself reads.

function connectionRow(data: {
  kind: FleetKind;
  name: string;
  isEnabled: boolean | undefined;
  lastError: string | null | undefined;
  lastSeenAt: Date | string | null | undefined;
  route: Route;
}): FleetRow {
  const error: string | undefined = data.lastError?.trim() || undefined;

  return {
    kind: data.kind,
    name: data.name,
    status:
      data.isEnabled === false
        ? FleetConnectionStatus.Paused
        : error
          ? FleetConnectionStatus.Error
          : FleetConnectionStatus.Connected,
    statusDetail: error,
    isOutdated: false,
    lastSeenAt: toDate(data.lastSeenAt),
    resourceRoute: data.route,
  };
}

// What a connection that is pulled from says of its last pull.
interface PulledConnection extends BaseModel {
  name?: string | undefined;
  isEnabled?: boolean | undefined;
  lastSuccessfulPullAt?: Date | undefined;
  lastPulledAt?: Date | undefined;
  lastError?: string | undefined;
}

function pulledConnectionSource<T extends PulledConnection>(data: {
  product: ProductKey;
  modelType: { new (): T };
  kind: FleetKind;
  page: PageMap;
}): FleetSource {
  return source<T>({
    product: data.product,
    modelType: data.modelType,
    select: {
      name: true,
      isEnabled: true,
      lastSuccessfulPullAt: true,
      lastPulledAt: true,
      lastError: true,
    },
    toRow: (record: T, id: string): FleetRow => {
      return connectionRow({
        kind: data.kind,
        name: record.name || id,
        isEnabled: record.isEnabled,
        lastError: record.lastError,
        lastSeenAt: record.lastSuccessfulPullAt || record.lastPulledAt,
        route: routeOf(data.page),
      });
    },
  });
}

// ---- AI agents.

const AI_AGENT_PAGES: Readonly<Partial<Record<AiResourceType, PageMap>>> = {
  [AiResourceType.Host]: PageMap.HOST_VIEW_AI_AGENT,
  [AiResourceType.DockerHost]: PageMap.DOCKER_HOST_VIEW_AI_AGENT,
  [AiResourceType.PodmanHost]: PageMap.PODMAN_HOST_VIEW_AI_AGENT,
  [AiResourceType.DockerSwarmCluster]:
    PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_AGENT,
  [AiResourceType.ProxmoxCluster]: PageMap.PROXMOX_CLUSTER_VIEW_AI_AGENT,
  [AiResourceType.VMwareVCenter]: PageMap.VMWARE_VCENTER_VIEW_AI_AGENT,
  [AiResourceType.CephCluster]: PageMap.CEPH_CLUSTER_VIEW_AI_AGENT,
  [AiResourceType.DatabaseServer]: PageMap.DATABASE_SERVER_VIEW_AI_AGENT,
  [AiResourceType.OpenStackCloud]: PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT,
  [AiResourceType.XcpNgPool]: PageMap.XCP_NG_POOL_VIEW_AI_AGENT,
  [AiResourceType.AwsAccount]: PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT,
  [AiResourceType.AzureSubscription]: PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT,
  [AiResourceType.GoogleCloudProject]: PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT,
};

function resourceAiAgentRoute(agent: ResourceAiAgent): Route {
  const resourceId: string | undefined = agent.resourceId?.toString();
  const page: PageMap | undefined = agent.resourceType
    ? AI_AGENT_PAGES[agent.resourceType]
    : undefined;

  return resourceId && page
    ? routeOf(page, resourceId)
    : routeOf(PageMap.INVENTORY_FLEET);
}

// ---- The sources.

const FLEET_SOURCES: ReadonlyArray<FleetSource> = [
  /*
   * A host's collector, the Android agent on a device, or nothing at all on a
   * host that a probe reads.
   */
  source<Host>({
    product: ProductKey.Hosts,
    modelType: Host,
    query: { isArchived: false },
    select: {
      ...COLLECTED_SELECT,
      hostIdentifier: true,
      osType: true,
      collectorInstanceUid: true,
      collectionMethod: true,
      collectionStatus: true,
      collectionErrorMessage: true,
    },
    toRow: (record: Host, id: string, context: FleetLoadContext): FleetRow => {
      if (record.collectionMethod === HostCollectionMethod.Probe) {
        return readByProbeRow({
          kind: FleetKind.AgentlessHost,
          name: record.name || record.hostIdentifier || id,
          collectionStatus: record.collectionStatus,
          collectionError: record.collectionErrorMessage,
          isReporting: record.otelCollectorStatus === "connected",
          lastSeenAt: record.lastSeenAt,
          route: routeOf(PageMap.HOST_VIEW, id),
        });
      }

      const isAndroid: boolean = HostOperatingSystem.isAndroid(record.osType);

      return collectedRow(record, id, context, {
        kind: isAndroid ? FleetKind.AndroidAgent : FleetKind.HostCollector,
        agentKind: isAndroid ? AgentKind.AndroidAgent : AgentKind.HostCollector,
        name: record.hostIdentifier,
        page: PageMap.HOST_VIEW,
        guidePage: PageMap.HOST_VIEW_DOCUMENTATION,
        upgradeGuideContext: {
          hostOsType: record.osType,
          isHostCollectorManaged: Boolean(record.collectorInstanceUid),
        },
      });
    },
  }),

  // The agent of a Server / VM monitor, once it has reported.
  source<Monitor>({
    product: ProductKey.Monitors,
    modelType: Monitor,
    query: { monitorType: MonitorType.Server, isArchived: false },
    select: { name: true, serverMonitorRequestReceivedAt: true },
    toRow: (
      record: Monitor,
      id: string,
      context: FleetLoadContext,
    ): FleetRow | null => {
      const lastSeenAt: Date | null = toDate(
        record.serverMonitorRequestReceivedAt,
      );

      if (!lastSeenAt) {
        return null;
      }

      const isSilent: boolean = OneUptimeDate.isBefore(
        lastSeenAt,
        OneUptimeDate.addRemoveMinutes(
          context.now,
          -INFRASTRUCTURE_AGENT_SILENT_AFTER_MINUTES,
        ),
      );

      return {
        kind: FleetKind.InfrastructureAgent,
        name: record.name || id,
        status: isSilent
          ? FleetConnectionStatus.Disconnected
          : FleetConnectionStatus.Connected,
        // Its version is in its last report, which is too much to read for a list.
        isOutdated: false,
        lastSeenAt: lastSeenAt,
        resourceRoute: routeOf(PageMap.MONITOR_VIEW, id),
        setupGuideRoute: routeOf(PageMap.MONITOR_VIEW_DOCUMENTATION, id),
      };
    },
  }),

  agentSource<KubernetesCluster>({
    product: ProductKey.Kubernetes,
    modelType: KubernetesCluster,
    kind: FleetKind.KubernetesAgent,
    agentKind: AgentKind.KubernetesAgent,
    page: PageMap.KUBERNETES_CLUSTER_VIEW,
    guidePage: PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION,
    identifier: "clusterIdentifier",
  }),

  agentSource<DockerHost>({
    product: ProductKey.Docker,
    modelType: DockerHost,
    kind: FleetKind.DockerAgent,
    agentKind: AgentKind.DockerAgent,
    page: PageMap.DOCKER_HOST_VIEW,
    guidePage: PageMap.DOCKER_HOST_VIEW_DOCUMENTATION,
    identifier: "hostIdentifier",
  }),

  agentSource<PodmanHost>({
    product: ProductKey.Podman,
    modelType: PodmanHost,
    kind: FleetKind.PodmanAgent,
    agentKind: AgentKind.PodmanAgent,
    page: PageMap.PODMAN_HOST_VIEW,
    guidePage: PageMap.PODMAN_HOST_VIEW_DOCUMENTATION,
    identifier: "hostIdentifier",
  }),

  agentSource<DockerSwarmCluster>({
    product: ProductKey.DockerSwarm,
    modelType: DockerSwarmCluster,
    kind: FleetKind.DockerSwarmAgent,
    agentKind: AgentKind.DockerSwarmAgent,
    page: PageMap.DOCKER_SWARM_CLUSTER_VIEW,
    guidePage: PageMap.DOCKER_SWARM_CLUSTER_VIEW_DOCUMENTATION,
  }),

  agentSource<ProxmoxCluster>({
    product: ProductKey.Proxmox,
    modelType: ProxmoxCluster,
    kind: FleetKind.ProxmoxAgent,
    agentKind: AgentKind.ProxmoxAgent,
    page: PageMap.PROXMOX_CLUSTER_VIEW,
    guidePage: PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION,
  }),

  source<VMwareVCenter>({
    product: ProductKey.VMware,
    modelType: VMwareVCenter,
    query: { isArchived: false },
    select: {
      ...COLLECTED_SELECT,
      collectionMethod: true,
      collectionStatus: true,
      collectionError: true,
    },
    toRow: (
      record: VMwareVCenter,
      id: string,
      context: FleetLoadContext,
    ): FleetRow => {
      if (record.collectionMethod === VMwareCollectionMethod.Probe) {
        return readByProbeRow({
          kind: FleetKind.AgentlessVCenter,
          name: record.name || id,
          collectionStatus: record.collectionStatus,
          collectionError: record.collectionError,
          isReporting: record.otelCollectorStatus === "connected",
          lastSeenAt: record.lastSeenAt,
          route: routeOf(PageMap.VMWARE_VCENTER_VIEW, id),
        });
      }

      return collectedRow(record, id, context, {
        kind: FleetKind.VMwareAgent,
        agentKind: AgentKind.VMwareAgent,
        page: PageMap.VMWARE_VCENTER_VIEW,
        guidePage: PageMap.VMWARE_VCENTER_VIEW_DOCUMENTATION,
      });
    },
  }),

  // A pool that a probe reads is its connection's, below.
  source<XcpNgPool>({
    product: ProductKey.XcpNg,
    modelType: XcpNgPool,
    query: { isArchived: false },
    select: { ...COLLECTED_SELECT, collectionMethod: true },
    toRow: (
      record: XcpNgPool,
      id: string,
      context: FleetLoadContext,
    ): FleetRow | null => {
      return record.collectionMethod === XcpNgCollectionMethod.Probe
        ? null
        : collectedRow(record, id, context, {
            kind: FleetKind.XcpNgAgent,
            agentKind: AgentKind.XcpNgAgent,
            page: PageMap.XCP_NG_POOL_VIEW,
            guidePage: PageMap.XCP_NG_POOL_VIEW_DOCUMENTATION,
          });
    },
  }),

  source<XcpNgConnection>({
    product: ProductKey.XcpNg,
    modelType: XcpNgConnection,
    select: {
      name: true,
      collectionStatus: true,
      collectionError: true,
      lastSuccessfulCollectionAt: true,
      lastCollectionAt: true,
    },
    toRow: (record: XcpNgConnection, id: string): FleetRow => {
      return readByProbeRow({
        kind: FleetKind.XcpNgConnection,
        name: record.name || id,
        collectionStatus: record.collectionStatus,
        collectionError: record.collectionError,
        lastSeenAt:
          record.lastSuccessfulCollectionAt || record.lastCollectionAt,
        route: routeOf(PageMap.XCP_NG_CONNECTION_VIEW, id),
      });
    },
  }),

  source<OpenStackCloud>({
    product: ProductKey.OpenStack,
    modelType: OpenStackCloud,
    query: { isArchived: false },
    select: {
      ...COLLECTED_SELECT,
      collectionMethod: true,
      collectionStatus: true,
      collectionError: true,
    },
    toRow: (
      record: OpenStackCloud,
      id: string,
      context: FleetLoadContext,
    ): FleetRow => {
      if (record.collectionMethod === OpenStackCollectionMethod.Probe) {
        return readByProbeRow({
          kind: FleetKind.AgentlessOpenStackCloud,
          name: record.name || id,
          collectionStatus: record.collectionStatus,
          collectionError: record.collectionError,
          isReporting: record.otelCollectorStatus === "connected",
          lastSeenAt: record.lastSeenAt,
          route: routeOf(PageMap.OPENSTACK_CLOUD_VIEW, id),
        });
      }

      return collectedRow(record, id, context, {
        kind: FleetKind.OpenStackAgent,
        agentKind: AgentKind.OpenStackAgent,
        page: PageMap.OPENSTACK_CLOUD_VIEW,
        guidePage: PageMap.OPENSTACK_CLOUD_VIEW_DOCUMENTATION,
      });
    },
  }),

  agentSource<CephCluster>({
    product: ProductKey.Ceph,
    modelType: CephCluster,
    kind: FleetKind.CephAgent,
    agentKind: AgentKind.CephAgent,
    page: PageMap.CEPH_CLUSTER_VIEW,
    guidePage: PageMap.CEPH_CLUSTER_VIEW_DOCUMENTATION,
  }),

  // An array that a probe reads is its connection's, below.
  source<StorageArray>({
    product: ProductKey.StorageArrays,
    modelType: StorageArray,
    query: { isArchived: false },
    select: { ...COLLECTED_SELECT, storageSystem: true },
    toRow: (
      record: StorageArray,
      id: string,
      context: FleetLoadContext,
    ): FleetRow | null => {
      return StorageArrayProbeCollectors.isProbeCollected(record.storageSystem)
        ? null
        : collectedRow(record, id, context, {
            kind: FleetKind.StorageArrayAgent,
            agentKind: AgentKind.StorageArrayAgent,
            page: PageMap.STORAGE_ARRAY_VIEW,
            guidePage: PageMap.STORAGE_ARRAY_VIEW_DOCUMENTATION,
          });
    },
  }),

  source<StorageArrayConnection>({
    product: ProductKey.StorageArrays,
    modelType: StorageArrayConnection,
    select: {
      name: true,
      collectionStatus: true,
      collectionError: true,
      lastSuccessfulCollectionAt: true,
      lastCollectionAt: true,
    },
    toRow: (record: StorageArrayConnection, id: string): FleetRow => {
      return readByProbeRow({
        kind: FleetKind.StorageArrayConnection,
        name: record.name || id,
        collectionStatus: record.collectionStatus,
        collectionError: record.collectionError,
        lastSeenAt:
          record.lastSuccessfulCollectionAt || record.lastCollectionAt,
        route: routeOf(PageMap.STORAGE_ARRAYS_CONNECTION_VIEW, id),
      });
    },
  }),

  source<DatabaseServer>({
    product: ProductKey.Databases,
    modelType: DatabaseServer,
    query: { isArchived: false },
    select: { ...COLLECTED_SELECT, collectorLastSeenAt: true },
    toRow: (
      record: DatabaseServer,
      id: string,
      context: FleetLoadContext,
    ): FleetRow | null => {
      return hasDatabaseServerCollector(record)
        ? collectedRow(record, id, context, {
            kind: FleetKind.DatabaseAgent,
            agentKind: AgentKind.DatabaseAgent,
            page: PageMap.DATABASE_SERVER_VIEW,
            guidePage: PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION,
            lastSeenAt: record.collectorLastSeenAt,
          })
        : null;
    },
  }),

  source<ResourceAiAgent>({
    modelType: ResourceAiAgent,
    select: {
      resourceType: true,
      resourceId: true,
      resourceIdentifier: true,
      connectionStatus: true,
      agentVersion: true,
      lastAliveAt: true,
    },
    toRow: (
      record: ResourceAiAgent,
      id: string,
      context: FleetLoadContext,
    ): FleetRow => {
      return {
        ...versionOf(
          AgentKind.ResourceAiAgent,
          record.agentVersion,
          context.serverVersion,
        ),
        kind: FleetKind.AiAgent,
        name: record.resourceIdentifier || id,
        status: collectorStatusOf(record.connectionStatus),
        lastSeenAt: toDate(record.lastAliveAt),
        upgradeGuideContext: { resourceType: record.resourceType },
        resourceRoute: resourceAiAgentRoute(record),
      };
    },
  }),

  source<KubernetesAiAgent>({
    product: ProductKey.Kubernetes,
    modelType: KubernetesAiAgent,
    select: {
      kubernetesClusterId: true,
      kubernetesCluster: { name: true },
      connectionStatus: true,
      agentVersion: true,
      lastAliveAt: true,
    },
    toRow: (
      record: KubernetesAiAgent,
      id: string,
      context: FleetLoadContext,
    ): FleetRow => {
      const clusterId: string | undefined =
        record.kubernetesClusterId?.toString();

      return {
        ...versionOf(
          AgentKind.ResourceAiAgent,
          record.agentVersion,
          context.serverVersion,
        ),
        kind: FleetKind.AiAgent,
        name: record.kubernetesCluster?.name || clusterId || id,
        status: collectorStatusOf(record.connectionStatus),
        lastSeenAt: toDate(record.lastAliveAt),
        resourceRoute: clusterId
          ? routeOf(PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT, clusterId)
          : routeOf(PageMap.KUBERNETES_CLUSTERS),
        setupGuideRoute: clusterId
          ? routeOf(PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION, clusterId)
          : undefined,
      };
    },
  }),

  source<Probe>({
    product: ProductKey.Monitors,
    modelType: Probe,
    select: {
      name: true,
      connectionStatus: true,
      reportedVersion: true,
      lastAlive: true,
    },
    restrictedColumns: ["reportedVersion"],
    toRow: (record: Probe, id: string, context: FleetLoadContext): FleetRow => {
      /*
       * Nothing is said of a version that the reader may not read: a probe
       * that says none is taken for one too old to say it.
       */
      const canReadVersion: boolean = PermissionGate.canReadColumn(
        new Probe(),
        "reportedVersion",
      );
      const release: ProbeReleaseComparison | null = canReadVersion
        ? ProbeReportedVersionUtil.getReleaseStatus({
            isGlobalProbe: false,
            reportedVersion: record.reportedVersion || null,
            lastAlive: record.lastAlive || null,
            serverVersion: context.serverVersion,
          })
        : null;
      const latestVersion: string | null =
        release?.status === ProbeReleaseStatus.Outdated
          ? release.serverRelease
          : null;

      return {
        kind: FleetKind.Probe,
        name: record.name || id,
        status:
          record.connectionStatus === ProbeConnectionStatus.Connected
            ? FleetConnectionStatus.Connected
            : FleetConnectionStatus.Disconnected,
        version: record.reportedVersion || null,
        probeRecord: canReadVersion ? record : undefined,
        isOutdated: release?.status === ProbeReleaseStatus.Outdated,
        latestVersion: latestVersion,
        lastSeenAt: toDate(record.lastAlive),
        resourceRoute: routeOf(PageMap.MONITORS_SETTINGS_PROBE_VIEW, id),
        setupGuideRoute: routeOf(PageMap.MONITORS_SETTINGS_PROBES),
      };
    },
  }),

  source<Runner>({
    product: ProductKey.Runbooks,
    modelType: Runner,
    query: { isGlobalRunner: false },
    select: {
      name: true,
      connectionStatus: true,
      agentVersion: true,
      lastAlive: true,
      hostInfo: true,
    },
    toRow: (
      record: Runner,
      id: string,
      context: FleetLoadContext,
    ): FleetRow => {
      return {
        /*
         * A Runner that never connected still says 1.0.0, the version every
         * new record starts with; the Kubernetes agent's own Runner is
         * upgraded with the agent's chart.
         */
        ...versionOf(
          isKubernetesAgentRunnerRow(record)
            ? AgentKind.KubernetesAgent
            : AgentKind.Runner,
          record.lastAlive ? record.agentVersion?.toString() : null,
          context.serverVersion,
        ),
        kind: FleetKind.Runner,
        name: record.name || id,
        status:
          record.connectionStatus === RunnerConnectionStatus.Connected
            ? FleetConnectionStatus.Connected
            : FleetConnectionStatus.Disconnected,
        lastSeenAt: toDate(record.lastAlive),
        resourceRoute: routeOf(PageMap.RUNBOOKS_RUNNER_VIEW, id),
        setupGuideRoute: routeOf(PageMap.RUNBOOKS_RUNNERS),
      };
    },
  }),

  pulledConnectionSource<CloudConnection>({
    product: ProductKey.Cloud,
    modelType: CloudConnection,
    kind: FleetKind.CloudConnection,
    page: PageMap.CLOUD_CONNECT,
  }),

  source<SecurityEventConnection>({
    product: ProductKey.SecurityEvents,
    modelType: SecurityEventConnection,
    select: {
      name: true,
      isEnabled: true,
      lastSuccessfulPollAt: true,
      lastPolledAt: true,
      lastError: true,
    },
    toRow: (record: SecurityEventConnection, id: string): FleetRow => {
      return connectionRow({
        kind: FleetKind.SecurityEventConnection,
        name: record.name || id,
        isEnabled: record.isEnabled,
        lastError: record.lastError,
        lastSeenAt: record.lastSuccessfulPollAt || record.lastPolledAt,
        route: routeOf(PageMap.SECURITY_EVENTS_CONNECTIONS),
      });
    },
  }),

  source<DataBiConnection>({
    product: ProductKey.DataObservability,
    modelType: DataBiConnection,
    select: {
      name: true,
      isEnabled: true,
      lastSyncedAt: true,
      lastSyncError: true,
    },
    toRow: (record: DataBiConnection, id: string): FleetRow => {
      return connectionRow({
        kind: FleetKind.BiTool,
        name: record.name || id,
        isEnabled: record.isEnabled,
        lastError: record.lastSyncError,
        lastSeenAt: record.lastSyncedAt,
        route: routeOf(PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS),
      });
    },
  }),

  pulledConnectionSource<DeviceManagementConnection>({
    product: ProductKey.Inventory,
    modelType: DeviceManagementConnection,
    kind: FleetKind.DeviceManagementConnection,
    page: PageMap.INVENTORY_MANAGED_DEVICES,
  }),

  pulledConnectionSource<NetworkControllerConnection>({
    product: ProductKey.Network,
    modelType: NetworkControllerConnection,
    kind: FleetKind.NetworkControllerConnection,
    page: PageMap.NETWORK_DEVICE_DISCOVERY,
  }),

  pulledConnectionSource<LlmObservabilityConnection>({
    product: ProductKey.Llm,
    modelType: LlmObservabilityConnection,
    kind: FleetKind.AiConnection,
    page: PageMap.LLM_CONNECT,
  }),
];

export async function loadProjectFleet(data: {
  projectId: ObjectID;
  offProducts: ReadonlyArray<ProductKey>;
  serverVersion?: string | undefined;
}): Promise<FleetLoadResult> {
  const context: FleetLoadContext = {
    projectId: data.projectId,
    serverVersion: data.serverVersion ?? AppVersion,
    now: OneUptimeDate.getCurrentDate(),
  };

  /*
   * Whether the reader may read what a source lists. Until their permissions
   * have landed, the source is asked for.
   */
  const mayRead: (modelType: { new (): BaseModel }) => boolean = (modelType: {
    new (): BaseModel;
  }): boolean => {
    return (
      !PermissionGate.hasPermissionSnapshot() ||
      PermissionGate.check(new modelType(), ModelAction.Read).isAllowed
    );
  };

  const sources: ReadonlyArray<FleetSource> = FLEET_SOURCES.filter(
    (fleetSource: FleetSource): boolean => {
      return (
        (!fleetSource.product ||
          !data.offProducts.includes(fleetSource.product)) &&
        mayRead(fleetSource.modelType)
      );
    },
  );
  const failed: Array<string> = [];
  let error: string | null = null;

  const batches: Array<Array<FleetItem>> = await Promise.all(
    sources.map(async (fleetSource: FleetSource): Promise<Array<FleetItem>> => {
      try {
        return await fleetSource.load(context);
      } catch (reason) {
        failed.push(new fleetSource.modelType().pluralName || "");
        error = error || API.getFriendlyMessage(reason);
        return [];
      }
    }),
  );

  return {
    items: sortFleetItems(batches.flat()),
    failed: failed,
    error: failed.length === sources.length ? error : null,
  };
}
