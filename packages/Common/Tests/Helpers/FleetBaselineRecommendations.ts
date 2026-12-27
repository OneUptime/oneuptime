import { getAllCloudAlertTemplates } from "../../Types/Monitor/CloudAlertTemplates";
import { CloudProvider } from "../../Types/Cloud/CloudPlatform";
import FleetAlertPolicyBuilder from "../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import MonitorRecommendationCatalog from "../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../../Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * THE BASELINE ALERTS A FLEET IS OFFERED, FROM THE WHOLE CATALOG.
 *
 * The curated 3-5 fleet-wide rules a resource type is offered when one is
 * connected or on its list's banner: FleetAlertPolicyBuilder chooses them
 * from what the catalog offers the type, or from the cloud templates for a
 * cloud resource. This module asks the catalog, which imports every type's
 * alert templates, so it is for code that has them already: the server, and
 * the tests. A page that offers one type's baselines loads that type's
 * templates alone (FleetBaselineRecommendationsLoader, #12734); both answer
 * alike (FleetBaselineRecommendationsLoader.test).
 */
export function getBaselineRecommendations(data: {
  resourceType: MonitorRecommendationResourceType;
  context?: MonitorRecommendationContext | undefined;
}): Array<MonitorRecommendation> {
  if (data.resourceType === MonitorRecommendationResourceType.CloudResource) {
    return getCloudFleetBaselineRecommendations({
      provider: FleetAlertPolicyBuilder.getBaselineCloudProvider(data.context),
    });
  }

  return FleetAlertPolicyBuilder.selectBaselineRecommendations({
    resourceType: data.resourceType,
    catalogRecommendations: MonitorRecommendationCatalog.getRecommendations(
      data.resourceType,
      data.context,
    ),
  });
}

/*
 * Fleet-scoped Cloud baseline recommendations for a specific provider (AWS,
 * Azure, GCP), or across all providers when `provider` is omitted.
 */
export function getCloudFleetBaselineRecommendations(data?: {
  provider?: CloudProvider | undefined;
  cloudAccountId?: string | undefined;
}): Array<MonitorRecommendation> {
  return FleetAlertPolicyBuilder.getCloudFleetBaselineRecommendations({
    cloudTemplates: getAllCloudAlertTemplates(),
    provider: data?.provider,
    cloudAccountId: data?.cloudAccountId,
  });
}
