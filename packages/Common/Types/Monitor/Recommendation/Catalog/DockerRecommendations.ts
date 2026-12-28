import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  DockerAlertTemplate,
  getAllDockerAlertTemplates,
} from "../../DockerAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Docker
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getDockerRecommendations(): Array<MonitorRecommendation> {
  return getAllDockerAlertTemplates().map((template: DockerAlertTemplate) => {
    return normalize({
      resourceType: MonitorRecommendationResourceType.Docker,
      monitorType: MonitorType.Docker,
      template: template,
      getMonitorStep: (args: MonitorRecommendationArgs) => {
        return template.getMonitorStep({
          hostIdentifier: args.resourceIdentifier,
          onlineMonitorStatusId: args.onlineMonitorStatusId,
          offlineMonitorStatusId: args.offlineMonitorStatusId,
          defaultIncidentSeverityId: args.defaultIncidentSeverityId,
          defaultAlertSeverityId: args.defaultAlertSeverityId,
          monitorName: args.monitorName,
        });
      },
    });
  });
}

const dockerRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Docker,
  monitorTypes: [MonitorType.Docker],
  resourceLabel: "Docker Host",
  identifierFieldName: "hostIdentifier",
  icon: IconProp.Docker,
  getRecommendations: getDockerRecommendations,
};

export default dockerRecommendations;
