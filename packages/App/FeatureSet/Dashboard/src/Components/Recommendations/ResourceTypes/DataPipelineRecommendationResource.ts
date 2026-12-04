import DataPipeline from "Common/Models/DatabaseModels/DataPipeline";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type DataPipeline for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

// A data pipeline: every template filters on its id, as each run's metrics carry it.
const dataPipelineRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.DataPipeline,
    modelType: DataPipeline,
    identifierFieldName: "_id",
    displayNameFieldName: "jobName",
  });

export default dataPipelineRecommendationResource;
