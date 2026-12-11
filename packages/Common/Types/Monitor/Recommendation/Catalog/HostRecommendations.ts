import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  HostAlertTemplate,
  getAllHostAlertTemplates,
  getAndroidHostAlertTemplates,
  getBareMetalHostAlertTemplates,
  getHostAlertTemplatesFor,
} from "../../HostAlertTemplates";
import HostOperatingSystem from "../../../../Utils/Host/HostOperatingSystem";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Host
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getHostRecommendationsFrom(
  templates: Array<HostAlertTemplate>,
): Array<MonitorRecommendation> {
  return templates.map((template: HostAlertTemplate) => {
    return normalize({
      resourceType: MonitorRecommendationResourceType.Host,
      monitorType: MonitorType.Host,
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

/*
 * A server is offered every host template; an Android device the ones it
 * answers and its own (#9802), its CPU one only once it reports CPU use.
 */
function getHostRecommendationsFor(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getHostRecommendationsFrom(
    getHostAlertTemplatesFor({
      isAndroid: HostOperatingSystem.isAndroid(context?.hostOsType),
      reportsCpu: context?.hostReportsCpu,
      isBareMetalBmc: context?.hostIsBareMetalBmc,
    }),
  );
}

function getAllHostRecommendations(): Array<MonitorRecommendation> {
  return getHostRecommendationsFrom([
    ...getAllHostAlertTemplates(),
    ...getAndroidHostAlertTemplates(),
    ...getBareMetalHostAlertTemplates(),
  ]);
}

const hostRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Host,
  monitorTypes: [MonitorType.Host],
  resourceLabel: "Host",
  identifierFieldName: "hostIdentifier",
  icon: IconProp.Server,
  getRecommendations: getHostRecommendationsFor,
  getAllPossibleRecommendations: getAllHostRecommendations,
};

export default hostRecommendations;
