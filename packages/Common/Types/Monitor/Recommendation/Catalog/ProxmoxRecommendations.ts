import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  ProxmoxAlertTemplate,
  getAllProxmoxAlertTemplates,
} from "../../ProxmoxAlertTemplates";
import {
  ProxmoxNotificationAlertTemplate,
  getAllProxmoxNotificationAlertTemplates,
} from "../../ProxmoxNotificationAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Proxmox
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getProxmoxRecommendations(): Array<MonitorRecommendation> {
  const metricRecommendations: Array<MonitorRecommendation> =
    getAllProxmoxAlertTemplates().map((template: ProxmoxAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.Proxmox,
        monitorType: MonitorType.Proxmox,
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

  /*
   * What Proxmox VE says itself - a failed backup job, a fenced node - are
   * logs of the cluster once its notifications reach OneUptime
   * (ProxmoxNotificationAlertTemplates), so their alerts are Logs monitors
   * scoped to the cluster: offered beside the metric templates, last,
   * under their own Notifications heading.
   */
  const notificationRecommendations: Array<MonitorRecommendation> =
    getAllProxmoxNotificationAlertTemplates().map(
      (template: ProxmoxNotificationAlertTemplate) => {
        return normalize({
          resourceType: MonitorRecommendationResourceType.Proxmox,
          monitorType: MonitorType.Logs,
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

  return [...metricRecommendations, ...notificationRecommendations];
}

const proxmoxRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Proxmox,
  // Metric templates, and the cluster's notifications' Logs monitors.
  monitorTypes: [MonitorType.Proxmox, MonitorType.Logs],
  resourceLabel: "Proxmox Cluster",
  identifierFieldName: "clusterIdentifier",
  icon: IconProp.Server,
  getRecommendations: getProxmoxRecommendations,
};

export default proxmoxRecommendations;
