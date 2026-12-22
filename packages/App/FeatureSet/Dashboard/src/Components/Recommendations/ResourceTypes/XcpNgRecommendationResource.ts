import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type XcpNg for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

/*
 * An XCP-ng pool's monitors are scoped by its XAPI UUID (the step's
 * poolIdentifier), the `xcp_ng.pool.id` every template filters on.
 */
const xcpNgRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.XcpNg,
    modelType: XcpNgPool,
    identifierFieldName: "poolIdentifier",
    displayNameFieldName: "name",
  });

export default xcpNgRecommendationResource;
