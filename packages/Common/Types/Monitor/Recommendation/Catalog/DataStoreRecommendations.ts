import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  DataObservabilityAlertTemplate,
  getAllDataObservabilityAlertTemplates,
} from "../../DataObservabilityAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type DataStore
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

// A data store's tables: the same set for every store, whatever its engine.
function getDataStoreRecommendations(): Array<MonitorRecommendation> {
  return getAllDataObservabilityAlertTemplates().map(
    (template: DataObservabilityAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.DataStore,
        monitorType: template.monitorType,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep({
            dataStoreId: args.resourceIdentifier,
            onlineMonitorStatusId: args.onlineMonitorStatusId,
            offlineMonitorStatusId: args.offlineMonitorStatusId,
            defaultIncidentSeverityId: args.defaultIncidentSeverityId,
            defaultAlertSeverityId: args.defaultAlertSeverityId,
            monitorName: args.monitorName,
          });
        },
      });
    },
  );
}

const dataStoreRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.DataStore,
  monitorTypes: [MonitorType.Metrics],
  resourceLabel: "Data Store",
  identifierFieldName: "dataStoreId",
  icon: IconProp.TableCells,
  getRecommendations: getDataStoreRecommendations,
};

export default dataStoreRecommendations;
