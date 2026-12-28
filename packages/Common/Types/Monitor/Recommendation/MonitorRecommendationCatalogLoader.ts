import { MonitorRecommendationResourceTypeDefinition } from "./Catalog/CatalogShared";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "./MonitorRecommendationTypes";

/*
 * ONE RESOURCE TYPE'S RECOMMENDATIONS, LOADED ON THEIR OWN (#12734).
 *
 * MonitorRecommendationCatalog imports every type's module, and each module
 * imports its type's alert templates: 1.65 MB of source in all. A page that
 * counts or offers one type's alerts loads that type's module here instead.
 * A resource's side-menu count and a list's baseline banner both do this,
 * so a host's page downloads the host templates and no others.
 *
 * Each module is the catalog's own definition of the type
 * (Catalog/<Type>Recommendations.ts), so a type loaded here answers as the
 * catalog does (MonitorRecommendationCatalogLoader.test). Answers undefined
 * for a type the catalog does not define.
 */
export async function loadResourceTypeDefinition(
  resourceType: MonitorRecommendationResourceType,
): Promise<MonitorRecommendationResourceTypeDefinition | undefined> {
  switch (resourceType) {
    case MonitorRecommendationResourceType.Kubernetes:
      return (await import("./Catalog/KubernetesRecommendations")).default;
    case MonitorRecommendationResourceType.Host:
      return (await import("./Catalog/HostRecommendations")).default;
    case MonitorRecommendationResourceType.Docker:
      return (await import("./Catalog/DockerRecommendations")).default;
    case MonitorRecommendationResourceType.DockerSwarm:
      return (await import("./Catalog/DockerSwarmRecommendations")).default;
    case MonitorRecommendationResourceType.Podman:
      return (await import("./Catalog/PodmanRecommendations")).default;
    case MonitorRecommendationResourceType.Proxmox:
      return (await import("./Catalog/ProxmoxRecommendations")).default;
    case MonitorRecommendationResourceType.OpenStack:
      return (await import("./Catalog/OpenStackRecommendations")).default;
    case MonitorRecommendationResourceType.VMware:
      return (await import("./Catalog/VMwareRecommendations")).default;
    case MonitorRecommendationResourceType.XcpNg:
      return (await import("./Catalog/XcpNgRecommendations")).default;
    case MonitorRecommendationResourceType.Ceph:
      return (await import("./Catalog/CephRecommendations")).default;
    case MonitorRecommendationResourceType.StorageArray:
      return (await import("./Catalog/StorageArrayRecommendations")).default;
    case MonitorRecommendationResourceType.IoTDevice:
      return (await import("./Catalog/IoTDeviceRecommendations")).default;
    case MonitorRecommendationResourceType.RumApplication:
      return (await import("./Catalog/RumApplicationRecommendations")).default;
    case MonitorRecommendationResourceType.Service:
      return (await import("./Catalog/ServiceRecommendations")).default;
    case MonitorRecommendationResourceType.DatabaseServer:
      return (await import("./Catalog/DatabaseServerRecommendations")).default;
    case MonitorRecommendationResourceType.DataStore:
      return (await import("./Catalog/DataStoreRecommendations")).default;
    case MonitorRecommendationResourceType.DataPipeline:
      return (await import("./Catalog/DataPipelineRecommendations")).default;
    case MonitorRecommendationResourceType.CloudResource:
      return (await import("./Catalog/CloudResourceRecommendations")).default;
    case MonitorRecommendationResourceType.CloudApp:
      return (await import("./Catalog/CloudAppRecommendations")).default;
    case MonitorRecommendationResourceType.ServerlessFunction:
      return (await import("./Catalog/ServerlessFunctionRecommendations"))
        .default;
    case MonitorRecommendationResourceType.MessageQueue:
      return (await import("./Catalog/MessageQueueRecommendations")).default;
    case MonitorRecommendationResourceType.DeviceManagementConnection:
      return (
        await import("./Catalog/DeviceManagementConnectionRecommendations")
      ).default;
    default:
      return undefined;
  }
}

/*
 * What to offer ONE resource of the type, as
 * MonitorRecommendationCatalog.getRecommendations answers, from the type's
 * module alone.
 */
export async function loadRecommendations(
  resourceType: MonitorRecommendationResourceType,
  context?: MonitorRecommendationContext | undefined,
): Promise<Array<MonitorRecommendation>> {
  const definition: MonitorRecommendationResourceTypeDefinition | undefined =
    await loadResourceTypeDefinition(resourceType);

  return definition ? definition.getRecommendations(context) : [];
}
