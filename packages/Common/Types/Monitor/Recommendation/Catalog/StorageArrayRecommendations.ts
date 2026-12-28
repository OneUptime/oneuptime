import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  StorageArrayAlertTemplate,
  getAllStorageArrayAlertTemplates,
  getStorageArrayAlertTemplatesForSystem,
} from "../../StorageArrayAlertTemplates";
import {
  StorageArrayLogAlertTemplate,
  getAllStorageArrayLogAlertTemplates,
  getStorageArrayLogAlertTemplatesForSystem,
} from "../../StorageArrayLogAlertTemplates";
import StorageSystemUtil from "../../../StorageArray/StorageSystemUtil";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type StorageArray
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The storage array adapter — two functions for the same reason as
 * Service's. `getStorageArrayRecommendations` answers "what should THIS
 * array be offered", which depends on its platform (a FlashBlade exports
 * none of a FlashArray's series); `getAllStorageArrayRecommendations` answers
 * "what can an array ever be offered". Each platform's templates come from
 * its own folder (StorageArrayPlatform.alertTemplates).
 */
function normalizeStorageArrayTemplate(
  template: StorageArrayAlertTemplate,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.StorageArray,
    monitorType: MonitorType.StorageArray,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        arrayIdentifier: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

/*
 * No known platform -> nothing, like a database without an engine. Every
 * template reads one platform's metrics, so offering every platform's sets
 * to an array whose platform is not known yet would put two cards of the
 * same name ("Critical Array Alert") on one array, one of which could never
 * fire — and an array of a platform OneUptime ships no templates for would
 * be offered another vendor's. The array reports its platform with its
 * first batch (the agent stamps `storage.system`; ingest also reads it off
 * the metric names), so the wait is one scrape.
 */
function getStorageArrayRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  if (!StorageSystemUtil.isKnownSystem(context?.storageSystem)) {
    return [];
  }

  return [
    ...getStorageArrayAlertTemplatesForSystem(context?.storageSystem).map(
      (template: StorageArrayAlertTemplate) => {
        return normalizeStorageArrayTemplate(template);
      },
    ),
    ...getStorageArrayLogAlertTemplatesForSystem(context?.storageSystem).map(
      (template: StorageArrayLogAlertTemplate) => {
        return normalizeStorageArrayLogTemplate(template);
      },
    ),
  ];
}

function getAllStorageArrayRecommendations(): Array<MonitorRecommendation> {
  return [
    ...getAllStorageArrayAlertTemplates().map(
      (template: StorageArrayAlertTemplate) => {
        return normalizeStorageArrayTemplate(template);
      },
    ),
    ...getAllStorageArrayLogAlertTemplates().map(
      (template: StorageArrayLogAlertTemplate) => {
        return normalizeStorageArrayLogTemplate(template);
      },
    ),
  ];
}

/*
 * The alerts an array raises itself, when its platform sends them as logs
 * (StorageArrayLogAlertTemplates, a PowerStore's syslog): Logs monitors
 * scoped to the array, offered after the metric templates under their own
 * Array Alerts heading.
 */
function normalizeStorageArrayLogTemplate(
  template: StorageArrayLogAlertTemplate,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.StorageArray,
    monitorType: MonitorType.Logs,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep({
        arrayIdentifier: args.resourceIdentifier,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });
    },
  });
}

const storageArrayRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.StorageArray,
    // Metric templates, and the Logs monitors of the alerts an array sends.
    monitorTypes: [MonitorType.StorageArray, MonitorType.Logs],
    resourceLabel: "Storage Array",
    identifierFieldName: "arrayIdentifier",
    icon: IconProp.StorageArray,
    getRecommendations: getStorageArrayRecommendations,
    getAllPossibleRecommendations: getAllStorageArrayRecommendations,
  };

export default storageArrayRecommendations;
