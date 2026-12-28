import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  CephAlertTemplate,
  getAllCephAlertTemplates,
} from "../../CephAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Ceph
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getCephRecommendations(): Array<MonitorRecommendation> {
  return getAllCephAlertTemplates().map((template: CephAlertTemplate) => {
    return normalize({
      resourceType: MonitorRecommendationResourceType.Ceph,
      monitorType: MonitorType.Ceph,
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
  });
}

const cephRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Ceph,
  monitorTypes: [MonitorType.Ceph],
  resourceLabel: "Ceph Cluster",
  identifierFieldName: "clusterIdentifier",
  icon: IconProp.Database,
  getRecommendations: getCephRecommendations,
};

export default cephRecommendations;
