import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  PodmanAlertTemplate,
  getAllPodmanAlertTemplates,
} from "../../PodmanAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Podman
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getPodmanRecommendations(): Array<MonitorRecommendation> {
  return getAllPodmanAlertTemplates().map((template: PodmanAlertTemplate) => {
    return normalize({
      resourceType: MonitorRecommendationResourceType.Podman,
      monitorType: MonitorType.Podman,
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

const podmanRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Podman,
  monitorTypes: [MonitorType.Podman],
  resourceLabel: "Podman Host",
  identifierFieldName: "hostIdentifier",
  icon: IconProp.Podman,
  getRecommendations: getPodmanRecommendations,
};

export default podmanRecommendations;
