import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { RecommendationResourceDefinition } from "./ResourceTypes/RecommendationResourceShared";

/*
 * HOW ONE RESOURCE TYPE IS READ, LOADED ON ITS OWN (#12734).
 *
 * RecommendationResourceRegistry imports every resource type's module, and
 * each module imports its type's model and what reads its context: a cloud
 * resource's alert templates, a queue's metric catalog. The side-menu count
 * of one resource loads that resource's type here instead, as it loads the
 * type's recommendations (MonitorRecommendationCatalogLoader), so a host's
 * page downloads how a host is read and nothing of the other types.
 *
 * Each module is the registry's own definition of the type
 * (ResourceTypes/<Type>RecommendationResource.ts), so a type loaded here
 * reads as the registry does (RecommendationResourceRegistryLoader.test).
 * Answers undefined for a type the registry does not define.
 */
export async function loadRecommendationResourceDefinition(
  resourceType: MonitorRecommendationResourceType,
): Promise<RecommendationResourceDefinition | undefined> {
  switch (resourceType) {
    case MonitorRecommendationResourceType.Kubernetes:
      return (await import("./ResourceTypes/KubernetesRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.Host:
      return (await import("./ResourceTypes/HostRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.Docker:
      return (await import("./ResourceTypes/DockerRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.DockerSwarm:
      return (await import("./ResourceTypes/DockerSwarmRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.Podman:
      return (await import("./ResourceTypes/PodmanRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.Proxmox:
      return (await import("./ResourceTypes/ProxmoxRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.OpenStack:
      return (await import("./ResourceTypes/OpenStackRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.VMware:
      return (await import("./ResourceTypes/VMwareRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.XcpNg:
      return (await import("./ResourceTypes/XcpNgRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.Ceph:
      return (await import("./ResourceTypes/CephRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.StorageArray:
      return (
        await import("./ResourceTypes/StorageArrayRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.IoTDevice:
      return (await import("./ResourceTypes/IoTDeviceRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.RumApplication:
      return (
        await import("./ResourceTypes/RumApplicationRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.Service:
      return (await import("./ResourceTypes/ServiceRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.DatabaseServer:
      return (
        await import("./ResourceTypes/DatabaseServerRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.DataStore:
      return (await import("./ResourceTypes/DataStoreRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.DataPipeline:
      return (
        await import("./ResourceTypes/DataPipelineRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.CloudResource:
      return (
        await import("./ResourceTypes/CloudResourceRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.CloudApp:
      return (await import("./ResourceTypes/CloudAppRecommendationResource"))
        .default;
    case MonitorRecommendationResourceType.ServerlessFunction:
      return (
        await import("./ResourceTypes/ServerlessFunctionRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.MessageQueue:
      return (
        await import("./ResourceTypes/MessageQueueRecommendationResource")
      ).default;
    case MonitorRecommendationResourceType.DeviceManagementConnection:
      return (
        await import(
          "./ResourceTypes/DeviceManagementConnectionRecommendationResource"
        )
      ).default;
    default:
      return undefined;
  }
}
