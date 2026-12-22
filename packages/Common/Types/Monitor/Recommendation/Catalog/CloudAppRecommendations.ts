import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  CloudAppAlertTemplate,
  getAllCloudAppAlertTemplates,
  getCloudAppAlertTemplatesFor,
} from "../../CloudAppAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type CloudApp
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The App Platforms app adapter, for the same reason as the cloud
 * resource's: each monitor is scoped by the app's own telemetry filter,
 * captured from the context, and an app whose telemetry cannot be told
 * apart from its environment's is offered nothing.
 */
function normalizeCloudAppTemplate(
  template: CloudAppAlertTemplate,
  context?: MonitorRecommendationContext | undefined,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.CloudApp,
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        cloudAppId: args.resourceIdentifier,
        telemetryFilters: context?.cloudAppTelemetryFilters || {},
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

function getCloudAppRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getCloudAppAlertTemplatesFor({
    telemetryFilters: context?.cloudAppTelemetryFilters,
  }).map((template: CloudAppAlertTemplate) => {
    return normalizeCloudAppTemplate(template, context);
  });
}

function getAllCloudAppRecommendations(): Array<MonitorRecommendation> {
  return getAllCloudAppAlertTemplates().map(
    (template: CloudAppAlertTemplate) => {
      return normalizeCloudAppTemplate(template);
    },
  );
}

const cloudAppRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.CloudApp,
  monitorTypes: [MonitorType.Traces, MonitorType.Metrics],
  resourceLabel: "App",
  identifierFieldName: "cloudAppId",
  icon: IconProp.Cube,
  getRecommendations: getCloudAppRecommendations,
  getAllPossibleRecommendations: getAllCloudAppRecommendations,
};

export default cloudAppRecommendations;
