import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  DockerSwarmAlertTemplate,
  getAllDockerSwarmAlertTemplates,
} from "../../DockerSwarmAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type DockerSwarm
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getDockerSwarmRecommendations(): Array<MonitorRecommendation> {
  return getAllDockerSwarmAlertTemplates().map(
    (template: DockerSwarmAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.DockerSwarm,
        monitorType: MonitorType.DockerSwarm,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep({
            clusterIdentifier: args.resourceIdentifier,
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

const dockerSwarmRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.DockerSwarm,
    monitorTypes: [MonitorType.DockerSwarm],
    resourceLabel: "Docker Swarm Cluster",
    identifierFieldName: "clusterIdentifier",
    icon: IconProp.DockerSwarm,
    getRecommendations: getDockerSwarmRecommendations,
  };

export default dockerSwarmRecommendations;
