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
  CloudAlertTemplate,
  CloudAlertTemplateArgs,
  getAllCloudAlertTemplates,
  getCloudAlertTemplateEquivalentSteps,
  getCloudAlertTemplatesFor,
} from "../../CloudAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type CloudResource
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The cloud resource adapter - two functions for the same reason as
 * Service's. `getCloudResourceRecommendations` answers "what should THIS
 * resource be offered": its cloud's and its type's templates, once its
 * metrics' attributes are recorded (getCloudAlertTemplatesFor); each one's
 * monitor is built on those attributes, its readings (an Azure metric's
 * stored name), its allocated storage and its connection limit, which is
 * why the context is captured here rather than passed per monitor. With
 * no context, a
 * resource is offered nothing: there is no cloud-agnostic template.
 * `getAllCloudResourceRecommendations` answers "what can a cloud resource
 * ever be offered", for resolving an id and the registry-wide checks.
 */
function normalizeCloudTemplate(
  template: CloudAlertTemplate,
  context?: MonitorRecommendationContext | undefined,
): MonitorRecommendation {
  const toTemplateArgs: (
    args: MonitorRecommendationArgs,
  ) => CloudAlertTemplateArgs = (
    args: MonitorRecommendationArgs,
  ): CloudAlertTemplateArgs => {
    return {
      cloudResourceId: args.resourceIdentifier,
      telemetryAttributes: context?.cloudTelemetryAttributes || {},
      readings: context?.cloudReadings,
      allocatedStorageGiB: context?.cloudAllocatedStorageGiB,
      connectionLimit: context?.cloudConnectionLimit?.limit?.limit,
      resourceName: context?.cloudResourceName,
      // Its window follows how often its connection reads it (#10028).
      readIntervalInMinutes: context?.cloudReadIntervalInMinutes,
      streamedMetrics: context?.cloudStreamedMetrics,
      onlineMonitorStatusId: args.onlineMonitorStatusId,
      offlineMonitorStatusId: args.offlineMonitorStatusId,
      defaultIncidentSeverityId: args.defaultIncidentSeverityId,
      defaultAlertSeverityId: args.defaultAlertSeverityId,
      monitorName: args.monitorName,
    };
  };

  return {
    ...normalize({
      resourceType: MonitorRecommendationResourceType.CloudResource,
      monitorType: template.monitorType,
      template: template,
      getMonitorStep: (args: MonitorRecommendationArgs) => {
        return template.getMonitorStep(toTemplateArgs(args));
      },
    }),
    /*
     * A monitor made before its connection's interval changed keeps its
     * window, and is still this recommendation.
     */
    getEquivalentMonitorSteps: (
      args: MonitorRecommendationArgs,
    ): Array<MonitorStep> => {
      return getCloudAlertTemplateEquivalentSteps(
        template,
        toTemplateArgs(args),
      );
    },
  };
}

function getCloudResourceRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getCloudAlertTemplatesFor({
    provider: context?.cloudProvider,
    resourceType: context?.cloudResourceType,
    telemetryAttributes: context?.cloudTelemetryAttributes,
    allocatedStorageGiB: context?.cloudAllocatedStorageGiB,
    connectionLimit: context?.cloudConnectionLimit?.limit?.limit,
    readings: context?.cloudReadings,
    isReadByConnection: context?.cloudReadByConnection === true,
  }).map((template: CloudAlertTemplate) => {
    return normalizeCloudTemplate(template, context);
  });
}

function getAllCloudResourceRecommendations(): Array<MonitorRecommendation> {
  return getAllCloudAlertTemplates().map((template: CloudAlertTemplate) => {
    return normalizeCloudTemplate(template);
  });
}

const cloudResourceRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.CloudResource,
    monitorTypes: [MonitorType.Metrics],
    resourceLabel: "Cloud Resource",
    identifierFieldName: "cloudResourceId",
    icon: IconProp.Cloud,
    getRecommendations: getCloudResourceRecommendations,
    getAllPossibleRecommendations: getAllCloudResourceRecommendations,
  };

export default cloudResourceRecommendations;
