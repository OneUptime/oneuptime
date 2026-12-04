import { MonitorRecommendationResourceType } from "./MonitorRecommendationTypes";

/*
 * THE RESOURCE TYPES WHOSE BASELINE ALERTS WATCH A WHOLE FLEET (#12704).
 *
 * FleetAlertPolicyBuilder answers this from FLEET_SCOPE_DEFINITIONS. The
 * builder imports the recommendation catalog, and the catalog imports
 * every monitor type's alert templates: 1.65 MB of source. So a page that
 * only asks whether to offer a type's baseline alerts (the dialog that adds
 * a cluster offers them only for these types) asks here instead. It loads
 * the builder, and with it the templates, only once it draws the offer.
 *
 * FleetScopedResourceTypes.test checks that this list and the builder's
 * table name the same types.
 */
export const FLEET_SCOPED_RESOURCE_TYPES: ReadonlyArray<MonitorRecommendationResourceType> =
  [
    MonitorRecommendationResourceType.Host,
    MonitorRecommendationResourceType.Kubernetes,
    MonitorRecommendationResourceType.Docker,
    MonitorRecommendationResourceType.Podman,
    MonitorRecommendationResourceType.DockerSwarm,
    MonitorRecommendationResourceType.Proxmox,
    MonitorRecommendationResourceType.VMware,
    MonitorRecommendationResourceType.XcpNg,
    MonitorRecommendationResourceType.OpenStack,
    MonitorRecommendationResourceType.Ceph,
    MonitorRecommendationResourceType.StorageArray,
    MonitorRecommendationResourceType.IoTDevice,
    MonitorRecommendationResourceType.DatabaseServer,
    MonitorRecommendationResourceType.CloudResource,
  ];

// Whether a resource type has fleet-wide baseline alerts to offer.
export function isFleetScopedResourceType(
  resourceType: MonitorRecommendationResourceType | undefined,
): boolean {
  return Boolean(
    resourceType && FLEET_SCOPED_RESOURCE_TYPES.includes(resourceType),
  );
}
