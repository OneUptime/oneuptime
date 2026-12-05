import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  XcpNgAlertTemplate,
  getAllXcpNgAlertTemplates,
} from "../../XcpNgAlertTemplates";
import {
  XcpNgEventAlertTemplate,
  getAllXcpNgEventAlertTemplates,
} from "../../XcpNgEventAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type XcpNg
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * Every XCP-ng pool is offered the same templates: what Xen Orchestra's
 * OpenMetrics plugin reports is the same for every pool. The identifier is
 * the pool's XAPI UUID (XcpNgPool.poolIdentifier), never its name.
 */
function getXcpNgRecommendations(): Array<MonitorRecommendation> {
  const metricRecommendations: Array<MonitorRecommendation> =
    getAllXcpNgAlertTemplates().map((template: XcpNgAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.XcpNg,
        monitorType: MonitorType.XcpNg,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep({
            poolIdentifier: args.resourceIdentifier,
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
   * What XCP-ng and Xen Orchestra say themselves - a VM that crashed, a host
   * HA lost, a failed backup job - are logs of the pool once a probe reads
   * them (XcpNgEventAlertTemplates), so their alerts are Logs monitors
   * scoped to the pool: offered beside the metric templates, last, under
   * their own Alarms and Backups headings.
   */
  const eventRecommendations: Array<MonitorRecommendation> =
    getAllXcpNgEventAlertTemplates().map(
      (template: XcpNgEventAlertTemplate) => {
        return normalize({
          resourceType: MonitorRecommendationResourceType.XcpNg,
          monitorType: MonitorType.Logs,
          template: template,
          getMonitorStep: (args: MonitorRecommendationArgs) => {
            return template.getMonitorStep({
              poolIdentifier: args.resourceIdentifier,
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

  return [...metricRecommendations, ...eventRecommendations];
}

const xcpNgRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.XcpNg,
  // Metric templates, and the Logs monitors over what XCP-ng says.
  monitorTypes: [MonitorType.XcpNg, MonitorType.Logs],
  resourceLabel: "XCP-ng Pool",
  identifierFieldName: "poolIdentifier",
  icon: IconProp.XcpNg,
  getRecommendations: getXcpNgRecommendations,
};

export default xcpNgRecommendations;
