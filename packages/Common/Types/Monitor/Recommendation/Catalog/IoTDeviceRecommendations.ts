import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  IoTAlertTemplate,
  getAllIoTAlertTemplates,
} from "../../IotAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type IoTDevice
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getIoTRecommendations(): Array<MonitorRecommendation> {
  return getAllIoTAlertTemplates().map((template: IoTAlertTemplate) => {
    return normalize({
      resourceType: MonitorRecommendationResourceType.IoTDevice,
      monitorType: MonitorType.IoTDevice,
      template: template,
      getMonitorStep: (args: MonitorRecommendationArgs) => {
        return template.getMonitorStep({
          fleetIdentifier: args.resourceIdentifier,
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

const iotDeviceRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.IoTDevice,
  monitorTypes: [MonitorType.IoTDevice],
  resourceLabel: "IoT Fleet",
  identifierFieldName: "fleetIdentifier",
  icon: IconProp.CPUChip,
  getRecommendations: getIoTRecommendations,
};

export default iotDeviceRecommendations;
