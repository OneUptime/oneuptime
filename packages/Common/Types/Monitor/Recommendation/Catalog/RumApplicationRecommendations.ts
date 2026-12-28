import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  RumAlertTemplate,
  getAllRumAlertTemplates,
  getRumAlertTemplates,
} from "../../RumAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type RumApplication
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The RUM adapter — two functions for the same reason as Service's.
 *
 * `getRumRecommendations` answers "what should THIS application be offered":
 * the templates for its kind of app, browser or mobile (#9589), less the
 * session replay budget alerts, which wait until the application records
 * replays (and, for the monthly pair, has a monthly budget), because only
 * then does the sweep write the series they watch. `getAllRumRecommendations`
 * answers "what can an application ever be offered" — without it, a dismissed
 * or created budget alert, or a mobile template on an application that turned
 * out to be a browser app, could not be resolved back from its id.
 */
function normalizeRumTemplate(
  template: RumAlertTemplate,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.RumApplication,
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        rumApplicationId: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

function getRumRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getRumAlertTemplates({
    sessionReplayEnabled: context?.sessionReplayEnabled,
    sessionReplayHasRecorded: context?.sessionReplayHasRecorded,
    sessionReplayMonthlyBudgetInGB: context?.sessionReplayMonthlyBudgetInGB,
    clientKind: context?.rumClientKind,
    customSignals: context?.customSignals,
  }).map((template: RumAlertTemplate) => {
    return normalizeRumTemplate(template);
  });
}

function getAllRumRecommendations(): Array<MonitorRecommendation> {
  return getAllRumAlertTemplates().map((template: RumAlertTemplate) => {
    return normalizeRumTemplate(template);
  });
}

const rumApplicationRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.RumApplication,
    /*
     * Logs too: a mobile app's crashes, ANRs and frozen frames are log
     * events (RumAlertTemplates' mobile templates, #9589).
     */
    monitorTypes: [
      MonitorType.Metrics,
      MonitorType.Traces,
      MonitorType.Logs,
      MonitorType.Exceptions,
    ],
    resourceLabel: "RUM Application",
    identifierFieldName: "rumApplicationId",
    icon: IconProp.Globe,
    getRecommendations: getRumRecommendations,
    getAllPossibleRecommendations: getAllRumRecommendations,
  };

export default rumApplicationRecommendations;
