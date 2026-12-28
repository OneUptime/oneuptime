import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "./MonitorRecommendationTypes";
import kubernetesRecommendations from "./Catalog/KubernetesRecommendations";
import hostRecommendations from "./Catalog/HostRecommendations";
import dockerRecommendations from "./Catalog/DockerRecommendations";
import dockerSwarmRecommendations from "./Catalog/DockerSwarmRecommendations";
import podmanRecommendations from "./Catalog/PodmanRecommendations";
import proxmoxRecommendations from "./Catalog/ProxmoxRecommendations";
import openStackRecommendations from "./Catalog/OpenStackRecommendations";
import vmwareRecommendations from "./Catalog/VMwareRecommendations";
import xcpNgRecommendations from "./Catalog/XcpNgRecommendations";
import cephRecommendations from "./Catalog/CephRecommendations";
import storageArrayRecommendations from "./Catalog/StorageArrayRecommendations";
import iotDeviceRecommendations from "./Catalog/IoTDeviceRecommendations";
import rumApplicationRecommendations from "./Catalog/RumApplicationRecommendations";
import serviceRecommendations from "./Catalog/ServiceRecommendations";
import databaseServerRecommendations from "./Catalog/DatabaseServerRecommendations";
import dataStoreRecommendations from "./Catalog/DataStoreRecommendations";
import dataPipelineRecommendations from "./Catalog/DataPipelineRecommendations";
import cloudResourceRecommendations from "./Catalog/CloudResourceRecommendations";
import cloudAppRecommendations from "./Catalog/CloudAppRecommendations";
import serverlessFunctionRecommendations from "./Catalog/ServerlessFunctionRecommendations";
import messageQueueRecommendations from "./Catalog/MessageQueueRecommendations";
import deviceManagementConnectionRecommendations from "./Catalog/DeviceManagementConnectionRecommendations";
import {
  MonitorRecommendationResourceTypeDefinition,
  getAllPossibleRecommendationsOf,
  getRecommendationCategories,
} from "./Catalog/CatalogShared";

export type { MonitorRecommendationResourceTypeDefinition } from "./Catalog/CatalogShared";
export { KUBERNETES_IMAGE_DISK_TEMPLATE_ID } from "./Catalog/KubernetesRecommendations";

/*
 * Every resource type's recommendations, each defined in a module of its
 * own (Catalog/<Type>Recommendations.ts, #12734), in this order: the order
 * getAllRecommendations lists them in. The server and the pages that list
 * every type read them here; a page that offers one type's alerts loads
 * that type's module alone (MonitorRecommendationCatalogLoader).
 */
const RESOURCE_TYPE_DEFINITIONS: Array<MonitorRecommendationResourceTypeDefinition> =
  [
    kubernetesRecommendations,
    hostRecommendations,
    dockerRecommendations,
    dockerSwarmRecommendations,
    podmanRecommendations,
    proxmoxRecommendations,
    openStackRecommendations,
    vmwareRecommendations,
    xcpNgRecommendations,
    cephRecommendations,
    storageArrayRecommendations,
    iotDeviceRecommendations,
    rumApplicationRecommendations,
    serviceRecommendations,
    databaseServerRecommendations,
    dataStoreRecommendations,
    dataPipelineRecommendations,
    cloudResourceRecommendations,
    cloudAppRecommendations,
    serverlessFunctionRecommendations,
    messageQueueRecommendations,
    deviceManagementConnectionRecommendations,
  ];

export default class MonitorRecommendationCatalog {
  public static getResourceTypeDefinitions(): Array<MonitorRecommendationResourceTypeDefinition> {
    return [...RESOURCE_TYPE_DEFINITIONS];
  }

  public static getResourceTypeDefinition(
    resourceType: MonitorRecommendationResourceType,
  ): MonitorRecommendationResourceTypeDefinition | undefined {
    return RESOURCE_TYPE_DEFINITIONS.find(
      (definition: MonitorRecommendationResourceTypeDefinition) => {
        return definition.resourceType === resourceType;
      },
    );
  }

  /*
   * What to offer ONE resource. `context` is what a caller knows about that
   * specific resource; omitting it is a valid answer meaning "nothing", and
   * yields the subset that is true of every resource of this type.
   */
  public static getRecommendations(
    resourceType: MonitorRecommendationResourceType,
    context?: MonitorRecommendationContext | undefined,
  ): Array<MonitorRecommendation> {
    const definition: MonitorRecommendationResourceTypeDefinition | undefined =
      this.getResourceTypeDefinition(resourceType);

    if (!definition) {
      return [];
    }

    return definition.getRecommendations(context);
  }

  /*
   * Every recommendation the catalog can produce, for any resource, in any
   * context.
   *
   * Deliberately takes no context. Its two jobs — resolving a
   * `recommendationId` back to its recommendation, and giving the
   * registry-wide invariant tests something exhaustive to run over — are both
   * jobs where filtering would silently weaken the answer. Resolving an id in
   * particular has to work from a dismissal row alone, which carries no
   * language.
   */
  public static getAllRecommendations(): Array<MonitorRecommendation> {
    return RESOURCE_TYPE_DEFINITIONS.flatMap(
      (definition: MonitorRecommendationResourceTypeDefinition) => {
        return this.getAllPossibleRecommendations(definition.resourceType);
      },
    );
  }

  /*
   * Every recommendation ONE resource type can ever produce, across every
   * context — `getAllRecommendations` narrowed to a single type.
   *
   * This, not `getRecommendations(resourceType)`, is what a per-type
   * invariant has to run over: with no context a database is offered nothing
   * at all (there is no engine-agnostic database template), a service only
   * its language-agnostic subset and a RUM application none of its session
   * replay budget alerts, so a check written against the context-free set
   * would silently skip every engine-, runtime- and replay-specific template.
   */
  public static getAllPossibleRecommendations(
    resourceType: MonitorRecommendationResourceType,
  ): Array<MonitorRecommendation> {
    const definition: MonitorRecommendationResourceTypeDefinition | undefined =
      this.getResourceTypeDefinition(resourceType);

    if (!definition) {
      return [];
    }

    return getAllPossibleRecommendationsOf(definition);
  }

  public static getRecommendationById(
    recommendationId: string,
  ): MonitorRecommendation | undefined {
    return this.getAllRecommendations().find(
      (recommendation: MonitorRecommendation) => {
        return recommendation.recommendationId === recommendationId;
      },
    );
  }

  /*
   * Distinct categories for a resource type, in the order the underlying
   * module declares its templates. Order matters for the UI: the modules list
   * their most important templates first, and the page renders category
   * sections in this order.
   */
  public static getCategories(
    resourceType: MonitorRecommendationResourceType,
    context?: MonitorRecommendationContext | undefined,
  ): Array<string> {
    return getRecommendationCategories(
      this.getRecommendations(resourceType, context),
    );
  }
}
