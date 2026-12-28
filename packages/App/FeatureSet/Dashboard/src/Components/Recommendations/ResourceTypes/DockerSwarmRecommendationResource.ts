import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type DockerSwarm for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

const dockerSwarmRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.DockerSwarm,
    modelType: DockerSwarmCluster,
    identifierFieldName: "name",
    displayNameFieldName: "name",
  });

export default dockerSwarmRecommendationResource;
