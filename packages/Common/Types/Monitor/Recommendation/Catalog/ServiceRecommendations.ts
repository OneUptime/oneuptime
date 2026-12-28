import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  ServiceAlertTemplate,
  getAllServiceAlertTemplates,
  getServiceAlertTemplates,
} from "../../ServiceAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Service
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The Service adapter, the first that is two functions rather than one (the
 * RUM adapter above and the database adapter below follow its pattern).
 *
 * `getServiceRecommendations` answers "what should THIS service be offered",
 * which depends on its runtime. `getAllServiceRecommendations` answers "what
 * can a service ever be offered", which does not. Both go through the same
 * normalizer so a template cannot be shaped differently depending on which
 * door it came through.
 */
function normalizeServiceTemplate(
  template: ServiceAlertTemplate,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.Service,
    /*
     * Read off the template rather than fixed, because the service catalog —
     * like RUM's — deliberately spans metric, trace, log and exception
     * monitors.
     */
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        serviceId: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

function getServiceRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getServiceAlertTemplates(context?.serviceLanguage).map(
    (template: ServiceAlertTemplate) => {
      return normalizeServiceTemplate(template);
    },
  );
}

function getAllServiceRecommendations(): Array<MonitorRecommendation> {
  return getAllServiceAlertTemplates().map((template: ServiceAlertTemplate) => {
    return normalizeServiceTemplate(template);
  });
}

const serviceRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Service,
  /*
   * Logs too: a spike in the service's error logs
   * (ServiceAlertTemplates' service-error-log-spike, #7146).
   */
  monitorTypes: [
    MonitorType.Metrics,
    MonitorType.Traces,
    MonitorType.Exceptions,
    MonitorType.Logs,
  ],
  resourceLabel: "Service",
  identifierFieldName: "serviceId",
  icon: IconProp.Code,
  getRecommendations: getServiceRecommendations,
  getAllPossibleRecommendations: getAllServiceRecommendations,
};

export default serviceRecommendations;
