import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  ServerlessAlertTemplate,
  getAllServerlessAlertTemplates,
  getServerlessAlertTemplatesFor,
} from "../../ServerlessAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type ServerlessFunction
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The serverless function adapter, like the app's: each monitor is scoped
 * by the function's faas.name, captured from the context, and a function
 * without one is offered nothing.
 */
function normalizeServerlessTemplate(
  template: ServerlessAlertTemplate,
  context?: MonitorRecommendationContext | undefined,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.ServerlessFunction,
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        serverlessFunctionId: args.resourceIdentifier,
        telemetryFilters: context?.serverlessFunctionTelemetryFilters || {},
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

function getServerlessRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getServerlessAlertTemplatesFor({
    telemetryFilters: context?.serverlessFunctionTelemetryFilters,
  }).map((template: ServerlessAlertTemplate) => {
    return normalizeServerlessTemplate(template, context);
  });
}

function getAllServerlessRecommendations(): Array<MonitorRecommendation> {
  return getAllServerlessAlertTemplates().map(
    (template: ServerlessAlertTemplate) => {
      return normalizeServerlessTemplate(template);
    },
  );
}

const serverlessFunctionRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.ServerlessFunction,
    monitorTypes: [MonitorType.Traces],
    resourceLabel: "Serverless Function",
    identifierFieldName: "serverlessFunctionId",
    icon: IconProp.Bolt,
    getRecommendations: getServerlessRecommendations,
    getAllPossibleRecommendations: getAllServerlessRecommendations,
  };

export default serverlessFunctionRecommendations;
