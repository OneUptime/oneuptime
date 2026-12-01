import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "./PageMap";
import RouteMap, { RouteUtil } from "./RouteMap";

const ENTITY_UUID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/*
 * Maps every telemetry ServiceType discriminator that has a native detail page
 * in the Dashboard to its PageMap route. Every route listed here takes
 * RouteParams.ModelID.
 *
 * ServiceType.IoTDevice rows carry the IoT fleet id (see
 * TelemetryEntityDisplay.ts), so they link to IOT_FLEET_VIEW.
 */
export const TELEMETRY_ENTITY_PAGE_MAP: Partial<Record<ServiceType, PageMap>> =
  {
    [ServiceType.OpenTelemetry]: PageMap.SERVICE_VIEW,
    [ServiceType.Monitor]: PageMap.MONITOR_VIEW,
    [ServiceType.NetworkDevice]: PageMap.NETWORK_DEVICE_VIEW,
    [ServiceType.Alert]: PageMap.ALERT_VIEW,
    [ServiceType.Incident]: PageMap.INCIDENT_VIEW,
    [ServiceType.ScheduledMaintenance]: PageMap.SCHEDULED_MAINTENANCE_VIEW,
    [ServiceType.ServiceLevelObjective]: PageMap.SLO_VIEW,
    [ServiceType.Host]: PageMap.HOST_VIEW,
    [ServiceType.DockerHost]: PageMap.DOCKER_HOST_VIEW,
    [ServiceType.PodmanHost]: PageMap.PODMAN_HOST_VIEW,
    [ServiceType.KubernetesCluster]: PageMap.KUBERNETES_CLUSTER_VIEW,
    [ServiceType.ProxmoxCluster]: PageMap.PROXMOX_CLUSTER_VIEW,
    [ServiceType.OpenStackCloud]: PageMap.OPENSTACK_CLOUD_VIEW,
    [ServiceType.CephCluster]: PageMap.CEPH_CLUSTER_VIEW,
    [ServiceType.StorageArray]: PageMap.STORAGE_ARRAY_VIEW,
    [ServiceType.DockerSwarmCluster]: PageMap.DOCKER_SWARM_CLUSTER_VIEW,
    [ServiceType.VMwareVCenter]: PageMap.VMWARE_VCENTER_VIEW,
    [ServiceType.XcpNgPool]: PageMap.XCP_NG_POOL_VIEW,
    [ServiceType.IoTDevice]: PageMap.IOT_FLEET_VIEW,
    [ServiceType.ServerlessFunction]: PageMap.SERVERLESS_FUNCTION_VIEW,
    [ServiceType.CloudResource]: PageMap.CLOUD_RESOURCE_VIEW,
    [ServiceType.RealUserMonitor]: PageMap.RUM_APPLICATION_VIEW,
    [ServiceType.DatabaseServer]: PageMap.DATABASE_SERVER_VIEW,
    [ServiceType.DataStore]: PageMap.DATA_OBSERVABILITY_STORE_VIEW,
    [ServiceType.DataPipeline]: PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW,
    [ServiceType.DataProduct]: PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW,
  };

export function getTelemetryEntityRoute(data: {
  entityId?: string | ObjectID | null | undefined;
  entityType?: ServiceType | string | null | undefined;
  projectId?: string | ObjectID | null | undefined;
}): Route | undefined {
  const rawId: string = data.entityId ? data.entityId.toString().trim() : "";
  if (!rawId || !ENTITY_UUID_PATTERN.test(rawId)) {
    return undefined;
  }

  const rawType: string = data.entityType ? data.entityType.toString() : "";
  if (!rawType || rawType === ServiceType.Unknown) {
    return undefined;
  }

  const page: PageMap | undefined =
    TELEMETRY_ENTITY_PAGE_MAP[rawType as ServiceType];
  if (!page) {
    return undefined;
  }

  /*
   * Synthetic "Unknown Service" telemetry stores the projectId in the
   * serviceId / primaryEntityId slot rather than a real entity row. Never
   * turn that placeholder id into a broken link.
   */
  const currentProjectId: string =
    data.projectId !== undefined
      ? data.projectId
        ? data.projectId.toString().trim()
        : ""
      : ProjectUtil.getCurrentProjectId()?.toString().trim() || "";

  if (
    currentProjectId &&
    currentProjectId.toLowerCase() === rawId.toLowerCase()
  ) {
    return undefined;
  }

  const routeTemplate: Route | undefined = RouteMap[page];
  if (!routeTemplate) {
    return undefined;
  }

  return RouteUtil.populateRouteParams(routeTemplate, {
    modelId: new ObjectID(rawId),
  });
}

export function getTraceServiceRoute(
  serviceId: string | ObjectID | null | undefined,
  projectId?: string | ObjectID | null | undefined,
): Route | undefined {
  return getTelemetryEntityRoute({
    entityId: serviceId,
    entityType: ServiceType.OpenTelemetry,
    projectId,
  });
}
