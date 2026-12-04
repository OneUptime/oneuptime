import MonitorStep from "../../MonitorStep";
import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  ManagedDeviceAlertTemplate,
  ManagedDeviceAlertTemplateArgs,
  getAllManagedDeviceAlertTemplates,
  getManagedDeviceAlertTemplateEquivalentSteps,
  getManagedDeviceAlertTemplatesFor,
  hasManagedDeviceAlertTemplateEquivalentSteps,
} from "../../ManagedDeviceAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type DeviceManagementConnection
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The device management connection adapter (#9835): a connection's monitors
 * read the readings its reads write - of its devices, and of itself
 * (#10006) - filtered on the connection's id, which is the resource
 * identifier. Its read interval, where the context says it, is what
 * Connection Stopped Reading waits three of; the default one otherwise.
 */
function normalizeManagedDeviceTemplate(
  template: ManagedDeviceAlertTemplate,
  context?: MonitorRecommendationContext | undefined,
): MonitorRecommendation {
  const readIntervalInMinutes: number | undefined =
    typeof context?.deviceManagementReadIntervalInMinutes === "number"
      ? context.deviceManagementReadIntervalInMinutes
      : undefined;
  const toTemplateArgs: (
    args: MonitorRecommendationArgs,
  ) => ManagedDeviceAlertTemplateArgs = (
    args: MonitorRecommendationArgs,
  ): ManagedDeviceAlertTemplateArgs => {
    return {
      deviceManagementConnectionId: args.resourceIdentifier,
      onlineMonitorStatusId: args.onlineMonitorStatusId,
      offlineMonitorStatusId: args.offlineMonitorStatusId,
      defaultIncidentSeverityId: args.defaultIncidentSeverityId,
      defaultAlertSeverityId: args.defaultAlertSeverityId,
      monitorName: args.monitorName,
      readIntervalInMinutes,
    };
  };
  const recommendation: MonitorRecommendation = normalize({
    resourceType: MonitorRecommendationResourceType.DeviceManagementConnection,
    monitorType: MonitorType.Metrics,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      return template.getMonitorStep(toTemplateArgs(args));
    },
  });

  if (!hasManagedDeviceAlertTemplateEquivalentSteps(template)) {
    return recommendation;
  }

  return {
    ...recommendation,
    /*
     * A monitor made from an earlier version of the template (a check-in's
     * or a security patch's from before its query read its service), or
     * before its connection's interval changed (Connection Stopped
     * Reading's, which keeps the wait it was made with), is still this
     * recommendation.
     */
    getEquivalentMonitorSteps: (
      args: MonitorRecommendationArgs,
    ): Array<MonitorStep> => {
      return getManagedDeviceAlertTemplateEquivalentSteps(
        template,
        toTemplateArgs(args),
      );
    },
  };
}

/*
 * A connection is offered its own service's templates (#9837): each says
 * the silence that means a device of that service is gone. A connection
 * whose service is not known is Esper's, as every connection was before.
 */
function getManagedDeviceRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getManagedDeviceAlertTemplatesFor(
    context?.deviceManagementProvider,
  ).map((template: ManagedDeviceAlertTemplate): MonitorRecommendation => {
    return normalizeManagedDeviceTemplate(template, context);
  });
}

function getAllManagedDeviceRecommendations(): Array<MonitorRecommendation> {
  return getAllManagedDeviceAlertTemplates().map(
    (template: ManagedDeviceAlertTemplate): MonitorRecommendation => {
      return normalizeManagedDeviceTemplate(template);
    },
  );
}

const deviceManagementConnectionRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.DeviceManagementConnection,
    monitorTypes: [MonitorType.Metrics],
    resourceLabel: "Device Management Connection",
    identifierFieldName: "deviceManagementConnectionId",
    icon: IconProp.DevicePhoneMobile,
    getRecommendations: getManagedDeviceRecommendations,
    getAllPossibleRecommendations: getAllManagedDeviceRecommendations,
  };

export default deviceManagementConnectionRecommendations;
