import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type Proxmox for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

const proxmoxRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.Proxmox,
    modelType: ProxmoxCluster,
    identifierFieldName: "name",
    displayNameFieldName: "name",
  });

export default proxmoxRecommendationResource;
