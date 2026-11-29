import Alert from "../../../Models/DatabaseModels/Alert";
import CephCluster from "../../../Models/DatabaseModels/CephCluster";
import StorageArray from "../../../Models/DatabaseModels/StorageArray";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataPipeline from "../../../Models/DatabaseModels/DataPipeline";
import DataProduct from "../../../Models/DatabaseModels/DataProduct";
import DataReconciliation from "../../../Models/DatabaseModels/DataReconciliation";
import DataBiConnection from "../../../Models/DatabaseModels/DataBiConnection";
import DeviceManagementConnection from "../../../Models/DatabaseModels/DeviceManagementConnection";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DockerHost from "../../../Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "../../../Models/DatabaseModels/DockerSwarmCluster";
import Host from "../../../Models/DatabaseModels/Host";
import Incident from "../../../Models/DatabaseModels/Incident";
import IoTFleet from "../../../Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import PodmanHost from "../../../Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "../../../Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "../../../Models/DatabaseModels/OpenStackCloud";
import RumApplication from "../../../Models/DatabaseModels/RumApplication";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ServerlessFunction from "../../../Models/DatabaseModels/ServerlessFunction";
import Service from "../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import VMwareVCenter from "../../../Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "../../../Models/DatabaseModels/XcpNgPool";
import ServiceType from "../../../Types/Telemetry/ServiceType";

/*
 * WHAT A TELEMETRY ENTITY IS CALLED, AND HOW A CHIP NAMING ONE IS DRAWN
 * (#11576).
 *
 * The display half of TelemetryEntityNames: the tables an entity id can be
 * in, what each kind is called, and the helpers a chip, a column or a
 * legend draws a resolved entity with - its type and name, and whether it
 * is gone or archived. It reads nothing, so it imports neither the
 * resolver nor ModelAPI nor PermissionGate, and the chip helpers that take
 * only this half (the explorers' chip displays, LogsEntityNames) load
 * without them: their suites run in Node with no stubs.
 *
 * The resolver, which reads the names, is TelemetryEntityNameResolver
 * (TelemetryEntityNames), which re-exports all of this for its importers.
 */

export interface ResolvedTelemetryEntity {
  id: string;
  name: string;
  entityType: ServiceType;
  // Human label for the entity's type, e.g. "RUM Application".
  typeLabel: string;
  // The record is archived: a chip naming it says so (#11213).
  isArchived?: boolean | undefined;
}

export type TelemetryEntityNameMap = Record<string, ResolvedTelemetryEntity>;

export interface TelemetryEntityTypeConfig {
  label: string;
  // Table the id lives in. Unknown has no table: its id is the projectId.
  modelType?: { new (): BaseModel } | undefined;
  // Columns tried in order for the display name.
  nameFields: Array<string>;
}

export const TELEMETRY_ENTITY_TYPES: Record<
  ServiceType,
  TelemetryEntityTypeConfig
> = {
  [ServiceType.OpenTelemetry]: {
    label: "Service",
    modelType: Service,
    nameFields: ["name"],
  },
  [ServiceType.RealUserMonitor]: {
    label: "RUM Application",
    modelType: RumApplication,
    nameFields: ["name", "appIdentifier"],
  },
  [ServiceType.Host]: {
    label: "Host",
    modelType: Host,
    nameFields: ["name", "hostIdentifier"],
  },
  [ServiceType.DockerHost]: {
    label: "Docker Host",
    modelType: DockerHost,
    nameFields: ["name", "hostIdentifier"],
  },
  [ServiceType.PodmanHost]: {
    label: "Podman Host",
    modelType: PodmanHost,
    nameFields: ["name", "hostIdentifier"],
  },
  [ServiceType.KubernetesCluster]: {
    label: "Kubernetes Cluster",
    modelType: KubernetesCluster,
    nameFields: ["name", "clusterIdentifier"],
  },
  [ServiceType.ProxmoxCluster]: {
    label: "Proxmox Cluster",
    modelType: ProxmoxCluster,
    nameFields: ["name"],
  },
  [ServiceType.OpenStackCloud]: {
    label: "OpenStack Cloud",
    modelType: OpenStackCloud,
    nameFields: ["name"],
  },
  [ServiceType.CephCluster]: {
    label: "Ceph Cluster",
    modelType: CephCluster,
    nameFields: ["name"],
  },
  [ServiceType.StorageArray]: {
    label: "Storage Array",
    modelType: StorageArray,
    nameFields: ["name"],
  },
  [ServiceType.DockerSwarmCluster]: {
    label: "Docker Swarm Cluster",
    modelType: DockerSwarmCluster,
    nameFields: ["name"],
  },
  [ServiceType.VMwareVCenter]: {
    label: "vCenter",
    modelType: VMwareVCenter,
    nameFields: ["name"],
  },
  [ServiceType.XcpNgPool]: {
    label: "XCP-ng Pool",
    modelType: XcpNgPool,
    nameFields: ["name"],
  },
  /*
   * ServiceType.IoTDevice rows carry the IoT *fleet* id, not a device id
   * (OtelIngestBaseService stamps data.iotFleetId), so resolve the fleet.
   */
  [ServiceType.IoTDevice]: {
    label: "IoT Fleet",
    modelType: IoTFleet,
    nameFields: ["name"],
  },
  [ServiceType.ServerlessFunction]: {
    label: "Serverless Function",
    modelType: ServerlessFunction,
    nameFields: ["name", "functionIdentifier"],
  },
  [ServiceType.CloudResource]: {
    label: "Cloud Resource",
    modelType: CloudResource,
    nameFields: ["name", "resourceIdentifier"],
  },
  [ServiceType.DatabaseServer]: {
    label: "Database",
    modelType: DatabaseServer,
    nameFields: ["name"],
  },
  // Data Observability's table health rows: the data store whose tables they describe.
  [ServiceType.DataStore]: {
    label: "Data Store",
    modelType: DataStore,
    nameFields: ["name"],
  },
  // Data Observability's pipeline run rows: the pipeline whose runs they describe.
  [ServiceType.DataPipeline]: {
    label: "Data Pipeline",
    modelType: DataPipeline,
    nameFields: ["jobName"],
  },
  // Data Observability's data product rows: the product whose freshness they describe.
  [ServiceType.DataProduct]: {
    label: "Data Product",
    modelType: DataProduct,
    nameFields: ["name"],
  },
  // Data Observability's reconciliation rows: the reconciliation whose comparisons they describe.
  [ServiceType.DataReconciliation]: {
    label: "Data Reconciliation",
    modelType: DataReconciliation,
    nameFields: ["name"],
  },
  // Data Observability's BI tool rows: the Power BI tool whose datasets' refreshes they describe.
  [ServiceType.DataBiConnection]: {
    label: "BI Tool",
    modelType: DataBiConnection,
    nameFields: ["name"],
  },
  // A device management connection's readings: the connection whose devices' check-ins they are.
  [ServiceType.DeviceManagementConnection]: {
    label: "Device Management Connection",
    modelType: DeviceManagementConnection,
    nameFields: ["name"],
  },
  [ServiceType.NetworkDevice]: {
    label: "Network Device",
    modelType: NetworkDevice,
    nameFields: ["name", "hostname"],
  },
  [ServiceType.Monitor]: {
    label: "Monitor",
    modelType: Monitor,
    nameFields: ["name"],
  },
  [ServiceType.Incident]: {
    label: "Incident",
    modelType: Incident,
    nameFields: ["title"],
  },
  [ServiceType.Alert]: {
    label: "Alert",
    modelType: Alert,
    nameFields: ["title"],
  },
  [ServiceType.ScheduledMaintenance]: {
    label: "Scheduled Maintenance",
    modelType: ScheduledMaintenance,
    nameFields: ["title"],
  },
  // The oneuptime.slo.* series carry the SLO id (SloMetricUtil).
  [ServiceType.ServiceLevelObjective]: {
    label: "SLO",
    modelType: ServiceLevelObjective,
    nameFields: ["name"],
  },
  // Unattributed telemetry: the id is the projectId and there is no row.
  [ServiceType.Unknown]: {
    label: "Service",
    modelType: undefined,
    nameFields: [],
  },
};

/*
 * Order ids of unknown type are tried in. Service first — it is by far the
 * most common primary entity, so most lookups finish in one request — then
 * every other table in parallel for whatever is still unresolved.
 */
export const TELEMETRY_ENTITY_RESOLUTION_ORDER: Array<ServiceType> = [
  ServiceType.OpenTelemetry,
  ServiceType.RealUserMonitor,
  ServiceType.Host,
  ServiceType.DockerHost,
  ServiceType.PodmanHost,
  ServiceType.KubernetesCluster,
  ServiceType.ServerlessFunction,
  ServiceType.CloudResource,
  ServiceType.DatabaseServer,
  ServiceType.DataStore,
  ServiceType.DataPipeline,
  ServiceType.DataProduct,
  ServiceType.DataReconciliation,
  ServiceType.DataBiConnection,
  ServiceType.DeviceManagementConnection,
  ServiceType.IoTDevice,
  ServiceType.ProxmoxCluster,
  ServiceType.OpenStackCloud,
  ServiceType.CephCluster,
  ServiceType.StorageArray,
  ServiceType.DockerSwarmCluster,
  ServiceType.VMwareVCenter,
  ServiceType.XcpNgPool,
  ServiceType.NetworkDevice,
  ServiceType.Monitor,
  ServiceType.Incident,
  ServiceType.Alert,
  ServiceType.ScheduledMaintenance,
  ServiceType.ServiceLevelObjective,
];

// Chip key used for a primaryEntityId chip whose entity is not resolved yet.
export const DEFAULT_TELEMETRY_ENTITY_LABEL: string = "Service";

const isServiceType: (value: string) => value is ServiceType = (
  value: string,
): value is ServiceType => {
  return Object.prototype.hasOwnProperty.call(TELEMETRY_ENTITY_TYPES, value);
};

export const getTelemetryEntityTypeLabel: (
  entityType: ServiceType | string | null | undefined,
) => string = (entityType: ServiceType | string | null | undefined): string => {
  if (!entityType) {
    return DEFAULT_TELEMETRY_ENTITY_LABEL;
  }
  const key: string = entityType.toString();
  if (!isServiceType(key)) {
    return DEFAULT_TELEMETRY_ENTITY_LABEL;
  }
  return TELEMETRY_ENTITY_TYPES[key].label;
};

/*
 * Display for a chip / label that names a telemetry entity by id. `key` is
 * the entity's type label once resolved ("RUM Application"), else the
 * caller's fallback (the facet title, normally "Service"). `value` is the
 * entity name once resolved, else the fallback display value, else the id.
 */
export const getTelemetryEntityDisplay: (data: {
  id: string;
  nameMap: TelemetryEntityNameMap | undefined;
  fallbackKey?: string | undefined;
  fallbackValue?: string | undefined;
}) => { key: string; value: string } = (data: {
  id: string;
  nameMap: TelemetryEntityNameMap | undefined;
  fallbackKey?: string | undefined;
  fallbackValue?: string | undefined;
}): { key: string; value: string } => {
  const resolved: ResolvedTelemetryEntity | undefined = data.nameMap?.[data.id];
  const fallbackKey: string =
    data.fallbackKey || DEFAULT_TELEMETRY_ENTITY_LABEL;
  if (!resolved) {
    return {
      key: fallbackKey,
      value: data.fallbackValue || data.id,
    };
  }
  return {
    key: resolved.typeLabel || fallbackKey,
    value: resolved.name,
  };
};

/*
 * A CHIP THAT NAMES AN ENTITY GONE, OR ARCHIVED (#11213).
 *
 * A chip a link or a saved view brought holds an id, and once the record
 * behind it is deleted - or out of the reader's reach - nothing names it,
 * so the chip read as the raw id. What the chip is drawn as, beside its
 * name: NotFound once every table it was looked up in has answered without
 * it (TelemetryEntityLookupResult.notFound) and nothing else named it, so
 * the chip reads "No longer available" (getActiveFilterValueText); never
 * while a read is in flight, never after one failed. Archived when the
 * record it names is: "{{name}} (archived)". The chip keeps its id, so it
 * still filters as saved, and is taken out like any other.
 */
export interface TelemetryEntityChipMarks {
  isNotFound?: true | undefined;
  isArchived?: true | undefined;
}

export const getTelemetryEntityChipMarks: (data: {
  id: string;
  // A name for it from somewhere else: a loaded service, a facet's server name.
  knownName?: string | undefined;
  // Whether that somewhere else says it is archived.
  isKnownArchived?: boolean | undefined;
  names?: TelemetryEntityNameMap | undefined;
  // The ids the lookup settled as naming nothing.
  notFound?: ReadonlySet<string> | undefined;
}) => TelemetryEntityChipMarks = (data: {
  id: string;
  knownName?: string | undefined;
  isKnownArchived?: boolean | undefined;
  names?: TelemetryEntityNameMap | undefined;
  notFound?: ReadonlySet<string> | undefined;
}): TelemetryEntityChipMarks => {
  const id: string = (data.id || "").trim();

  if ((data.knownName || "").trim()) {
    return data.isKnownArchived ? { isArchived: true } : {};
  }

  const resolved: ResolvedTelemetryEntity | undefined = data.names?.[id];

  if (resolved) {
    return resolved.isArchived ? { isArchived: true } : {};
  }

  return id && data.notFound?.has(id) ? { isNotFound: true } : {};
};

/*
 * A chip with its marks set as `marks` says, and none it no longer has:
 * a chip named since it was marked gone is gone no more.
 */
export const withTelemetryEntityChipMarks: <
  T extends {
    isNotFound?: boolean | undefined;
    isArchived?: boolean | undefined;
  },
>(
  chip: T,
  marks: TelemetryEntityChipMarks,
) => T = <
  T extends {
    isNotFound?: boolean | undefined;
    isArchived?: boolean | undefined;
  },
>(
  chip: T,
  marks: TelemetryEntityChipMarks,
): T => {
  // Nothing to say, and nothing said before: the chip as it came.
  if (
    !marks.isNotFound &&
    !marks.isArchived &&
    chip.isNotFound === undefined &&
    chip.isArchived === undefined
  ) {
    return chip;
  }

  const marked: T = { ...chip };

  delete marked.isNotFound;
  delete marked.isArchived;

  if (marks.isNotFound) {
    marked.isNotFound = true;
  }

  if (marks.isArchived) {
    marked.isArchived = true;
  }

  return marked;
};
