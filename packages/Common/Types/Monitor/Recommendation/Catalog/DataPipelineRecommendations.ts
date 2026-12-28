import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  DataPipelineAlertTemplate,
  getAllDataPipelineAlertTemplates,
} from "../../DataPipelineAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type DataPipeline
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

// A data pipeline's runs: the same set for every pipeline, whatever sends its events.
function getDataPipelineRecommendations(): Array<MonitorRecommendation> {
  return getAllDataPipelineAlertTemplates().map(
    (template: DataPipelineAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.DataPipeline,
        monitorType: template.monitorType,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep({
            dataPipelineId: args.resourceIdentifier,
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

const dataPipelineRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.DataPipeline,
    monitorTypes: [MonitorType.Metrics],
    resourceLabel: "Data Pipeline",
    identifierFieldName: "dataPipelineId",
    icon: IconProp.Workflow,
    getRecommendations: getDataPipelineRecommendations,
  };

export default dataPipelineRecommendations;
