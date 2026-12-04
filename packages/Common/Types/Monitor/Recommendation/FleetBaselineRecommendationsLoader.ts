import FleetAlertPolicyBuilder from "./FleetAlertPolicyBuilder";
import { loadRecommendations } from "./MonitorRecommendationCatalogLoader";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "./MonitorRecommendationTypes";

/*
 * THE BASELINE ALERTS A FLEET IS OFFERED, LOADING ONE TYPE'S TEMPLATES (#12734).
 *
 * FleetBaselineRecommendations' answer, but it loads only what this resource
 * type's baselines are chosen from: the type's module of the catalog
 * (MonitorRecommendationCatalogLoader), or the cloud templates for a cloud
 * resource. The baseline alerts banner above a list and the dialogs that
 * offer them ask here. Before, they loaded every type's alert templates,
 * about 1.3 MB minified, to offer one type's rules.
 */
export async function loadBaselineRecommendations(data: {
  resourceType: MonitorRecommendationResourceType;
  context?: MonitorRecommendationContext | undefined;
}): Promise<Array<MonitorRecommendation>> {
  if (data.resourceType === MonitorRecommendationResourceType.CloudResource) {
    const { getAllCloudAlertTemplates } = await import(
      "../CloudAlertTemplates"
    );

    return FleetAlertPolicyBuilder.getCloudFleetBaselineRecommendations({
      cloudTemplates: getAllCloudAlertTemplates(),
      provider: FleetAlertPolicyBuilder.getBaselineCloudProvider(data.context),
    });
  }

  // A type with no fleet scope has no baselines: nothing to load for it.
  if (!FleetAlertPolicyBuilder.supportsFleetScope(data.resourceType)) {
    return [];
  }

  return FleetAlertPolicyBuilder.selectBaselineRecommendations({
    resourceType: data.resourceType,
    catalogRecommendations: await loadRecommendations(
      data.resourceType,
      data.context,
    ),
  });
}
