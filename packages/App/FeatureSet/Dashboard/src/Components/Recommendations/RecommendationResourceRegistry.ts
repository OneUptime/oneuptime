import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import kubernetesRecommendationResource from "./ResourceTypes/KubernetesRecommendationResource";
import hostRecommendationResource from "./ResourceTypes/HostRecommendationResource";
import dockerRecommendationResource from "./ResourceTypes/DockerRecommendationResource";
import dockerSwarmRecommendationResource from "./ResourceTypes/DockerSwarmRecommendationResource";
import podmanRecommendationResource from "./ResourceTypes/PodmanRecommendationResource";
import proxmoxRecommendationResource from "./ResourceTypes/ProxmoxRecommendationResource";
import openStackRecommendationResource from "./ResourceTypes/OpenStackRecommendationResource";
import vmwareRecommendationResource from "./ResourceTypes/VMwareRecommendationResource";
import xcpNgRecommendationResource from "./ResourceTypes/XcpNgRecommendationResource";
import cephRecommendationResource from "./ResourceTypes/CephRecommendationResource";
import storageArrayRecommendationResource from "./ResourceTypes/StorageArrayRecommendationResource";
import iotDeviceRecommendationResource from "./ResourceTypes/IoTDeviceRecommendationResource";
import rumApplicationRecommendationResource from "./ResourceTypes/RumApplicationRecommendationResource";
import serviceRecommendationResource from "./ResourceTypes/ServiceRecommendationResource";
import databaseServerRecommendationResource from "./ResourceTypes/DatabaseServerRecommendationResource";
import dataStoreRecommendationResource from "./ResourceTypes/DataStoreRecommendationResource";
import dataPipelineRecommendationResource from "./ResourceTypes/DataPipelineRecommendationResource";
import cloudResourceRecommendationResource from "./ResourceTypes/CloudResourceRecommendationResource";
import cloudAppRecommendationResource from "./ResourceTypes/CloudAppRecommendationResource";
import serverlessFunctionRecommendationResource from "./ResourceTypes/ServerlessFunctionRecommendationResource";
import messageQueueRecommendationResource from "./ResourceTypes/MessageQueueRecommendationResource";
import deviceManagementConnectionRecommendationResource from "./ResourceTypes/DeviceManagementConnectionRecommendationResource";
import {
  RecommendationResourceDefinition,
  RecommendationResourceIdentity,
  getCreatedMonitorLinker,
  getResourceSelect,
  loadResourceContext,
  readResourceContext,
  readResourceIdentity,
} from "./ResourceTypes/RecommendationResourceShared";

export type {
  RecommendationResourceDefinition,
  RecommendationResourceIdentity,
} from "./ResourceTypes/RecommendationResourceShared";
export { joinCloudRecommendationNotes } from "./ResourceTypes/RecommendationResourceShared";
export {
  readCloudResourceRecommendationContext,
  readCloudConnectionRecommendationContext,
  CLOUD_RECOMMENDATION_CONNECTION_SELECT,
  loadCloudResourceRecommendationContext,
  isCloudAlertWindowWidened,
  describeCloudReadIntervalCost,
  describeCloudResourceRecommendationContext,
} from "./ResourceTypes/CloudResourceRecommendationResource";
export type { CloudRecommendationConnection } from "./ResourceTypes/CloudResourceRecommendationResource";
export {
  readCloudAppRecommendationContext,
  loadCloudAppRecommendationContext,
  describeCloudAppRecommendationContext,
} from "./ResourceTypes/CloudAppRecommendationResource";
export {
  readServerlessFunctionRecommendationContext,
  describeServerlessFunctionRecommendationContext,
} from "./ResourceTypes/ServerlessFunctionRecommendationResource";
export {
  MESSAGE_QUEUE_RECOMMENDATION_LOOKBACK_DAYS,
  readMessageQueueRecommendationContext,
  getMessageQueueRecommendableMetrics,
  loadMessageQueueRecommendationContext,
  describeMessageQueueRecommendationContext,
} from "./ResourceTypes/MessageQueueRecommendationResource";
export {
  readDeviceManagementRecommendationContext,
  describeDeviceManagementRecommendationContext,
} from "./ResourceTypes/DeviceManagementConnectionRecommendationResource";

/*
 * The App-side half of the recommendation registry.
 *
 * `MonitorRecommendationCatalog` in Common knows what to recommend for a
 * resource type. It cannot know which Postgres model that resource type is,
 * or which of that model's columns carries the identifier the telemetry is
 * tagged with — those are dashboard concerns. Before this file, that knowledge
 * was copy-pasted into nearly identical `View/Recommendations.tsx` pages
 * (fetch the model, read one field, pass three props), and there was no way
 * for anything else — like a side-menu count badge — to ask the same question
 * without a ninth copy.
 *
 * A resource type missing from this table renders no recommendations and no
 * badge, silently. `RecommendationResourceRegistry.test.ts` enumerates the
 * ENUM rather than this table, so adding a member to
 * `MonitorRecommendationResourceType` fails there until it is wired up here.
 */

/*
 * Which column each resource type scopes its monitors by, and why they differ:
 *
 *   Kubernetes  clusterIdentifier  agent-reported, stable across renames
 *   Host        hostIdentifier     agent-reported
 *   Docker      hostIdentifier     agent-reported
 *   Podman      hostIdentifier     agent-reported
 *   DockerSwarm name               model has no identifier column
 *   Proxmox     name               model has no identifier column
 *   VMware      name               VMwareVCenter.name IS the agent-stamped
 *                                  `vmware.vcenter.name` attribute
 *   XcpNg       poolIdentifier     the pool's XAPI UUID, the agent-stamped
 *                                  `xcp_ng.pool.id` attribute
 *   Ceph        name               model has no identifier column
 *   StorageArray name              StorageArray.name IS the agent-stamped
 *                                  `storage.array.name` attribute
 *   IoTDevice   name               IoTFleet has no identifier column
 *   RUM         _id                Metric/Span/Exception.primaryEntityId is
 *                                  the RumApplication row id
 *   Service     _id                same — primaryEntityId is the Service row
 *                                  id for OpenTelemetry telemetry
 *   Database    _id                the `oneuptime.database.server.id` stamp
 *                                  every template query filters on is the
 *                                  DatabaseServer row id
 *   DataStore   _id                the `oneuptime.data.store.id` stamp table
 *                                  health writes on every row is the
 *                                  DataStore row id
 *   DataPipeline _id               the `oneuptime.data.pipeline.id` each
 *                                  run's metrics carry is the DataPipeline
 *                                  row id
 *   CloudResource _id              every template's queries name the
 *                                  CloudResource row in their event scope
 *                                  (eventScope.cloudResourceId), beside the
 *                                  attributes its metrics are stored with
 *
 * The six `name` rows mean renaming one of those resources orphans its
 * existing monitors from the diff — they will show as available again. That is
 * pre-existing behaviour inherited from the per-page wiring, faithfully
 * preserved here rather than quietly changed: switching them to a different
 * column would break the diff for every monitor already created.
 */
const RESOURCE_DEFINITIONS: Array<RecommendationResourceDefinition> = [
  kubernetesRecommendationResource,
  hostRecommendationResource,
  dockerRecommendationResource,
  dockerSwarmRecommendationResource,
  podmanRecommendationResource,
  proxmoxRecommendationResource,
  openStackRecommendationResource,
  vmwareRecommendationResource,
  xcpNgRecommendationResource,
  cephRecommendationResource,
  storageArrayRecommendationResource,
  iotDeviceRecommendationResource,
  rumApplicationRecommendationResource,
  serviceRecommendationResource,
  databaseServerRecommendationResource,
  dataStoreRecommendationResource,
  dataPipelineRecommendationResource,
  cloudResourceRecommendationResource,
  cloudAppRecommendationResource,
  serverlessFunctionRecommendationResource,
  messageQueueRecommendationResource,
  deviceManagementConnectionRecommendationResource,
];

export default class RecommendationResourceRegistry {
  public static getDefinitions(): Array<RecommendationResourceDefinition> {
    return [...RESOURCE_DEFINITIONS];
  }

  public static getDefinition(
    resourceType: MonitorRecommendationResourceType,
  ): RecommendationResourceDefinition | undefined {
    return RESOURCE_DEFINITIONS.find(
      (definition: RecommendationResourceDefinition) => {
        return definition.resourceType === resourceType;
      },
    );
  }

  // The `select` to pass to `ModelAPI.getItem` for a resource type (getResourceSelect).
  public static getSelect(
    resourceType: MonitorRecommendationResourceType,
  ): Record<string, boolean> {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(resourceType);

    if (!definition) {
      return {};
    }

    return getResourceSelect(definition);
  }

  /*
   * What is known about one fetched resource that narrows its recommendations.
   *
   * Returns `{}` — not `undefined` — for every resource type without a reader,
   * for an unregistered type, and for a null model. An empty context and an
   * absent context mean the same thing to the catalog ("nothing is known"), and
   * returning the same shape from all four paths means no caller has to decide
   * which of them it is looking at.
   */
  public static readContext(data: {
    resourceType: MonitorRecommendationResourceType;
    model: BaseModel | null;
  }): MonitorRecommendationContext {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(data.resourceType);

    if (!definition) {
      return {};
    }

    return readResourceContext({ definition: definition, model: data.model });
  }

  /*
   * `readContext`, then whatever the definition must ask telemetry to
   * complete it (loadResourceContext): what the page and the side-menu
   * badge both render from.
   */
  public static async loadContext(data: {
    resourceType: MonitorRecommendationResourceType;
    model: BaseModel | null;
  }): Promise<MonitorRecommendationContext> {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(data.resourceType);

    if (!definition) {
      return {};
    }

    return await loadResourceContext({
      definition: definition,
      model: data.model,
    });
  }

  /*
   * A sentence explaining what narrowed this resource's recommendations, or
   * undefined when nothing did.
   *
   * Takes the context rather than the model so the page describes exactly the
   * context it rendered from — reading the model a second time here would let
   * the note and the list disagree.
   */
  public static describeContext(data: {
    resourceType: MonitorRecommendationResourceType;
    context: MonitorRecommendationContext;
  }): string | undefined {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(data.resourceType);

    if (!definition || !definition.describeContext) {
      return undefined;
    }

    return definition.describeContext(data.context);
  }

  // The card's description for one resource, or undefined for its own words.
  public static getCardDescription(data: {
    resourceType: MonitorRecommendationResourceType;
    context: MonitorRecommendationContext;
  }): string | undefined {
    return this.getDefinition(data.resourceType)?.getCardDescription?.(
      data.context,
    );
  }

  /*
   * What a monitor created for this resource is linked to, as a function
   * of the monitor, or undefined for the types that link nothing.
   */
  public static getMonitorLinker(data: {
    resourceType: MonitorRecommendationResourceType;
    resourceId: ObjectID;
    // What the page read about the resource: an app's environment, say.
    context?: MonitorRecommendationContext | undefined;
  }): ((monitor: Monitor) => void) | undefined {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(data.resourceType);

    if (!definition) {
      return undefined;
    }

    return getCreatedMonitorLinker({
      definition: definition,
      resourceId: data.resourceId,
      context: data.context,
    });
  }

  // Pull the identifier and display name out of a fetched model (readResourceIdentity).
  public static readResourceFields(data: {
    resourceType: MonitorRecommendationResourceType;
    model: BaseModel | null;
  }): RecommendationResourceIdentity {
    const definition: RecommendationResourceDefinition | undefined =
      this.getDefinition(data.resourceType);

    if (!definition) {
      return { resourceIdentifier: "", resourceDisplayName: "" };
    }

    return readResourceIdentity({ definition: definition, model: data.model });
  }
}
