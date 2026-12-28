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
  MessageQueueAlertTemplate,
  getAllMessageQueueAlertTemplates,
  getMessageQueueAlertTemplatesFor,
} from "../../MessageQueueAlertTemplates";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type MessageQueue
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

/*
 * The message queue adapter. A queue's monitor filters on the series its
 * broker reported for it (MessageQueueAlertTemplates), captured from the
 * context, so a queue is offered only the templates whose metric arrived
 * for it; the same template built without them has nothing to read and
 * stands for an empty monitor, which is never offered.
 */
function normalizeMessageQueueTemplate(
  template: MessageQueueAlertTemplate,
  context?: MonitorRecommendationContext | undefined,
): MonitorRecommendation {
  return normalize({
    resourceType: MonitorRecommendationResourceType.MessageQueue,
    monitorType: template.monitorType,
    template: template,
    getMonitorStep: (args: MonitorRecommendationArgs) => {
      const step: MonitorStep | null = template.getMonitorStep({
        observedSeries:
          context?.messageQueueObservedSeries?.[template.metricId] || [],
        identity: context?.messageQueueIdentity,
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        defaultIncidentSeverityId: args.defaultIncidentSeverityId,
        defaultAlertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
      });

      return (
        step ||
        MonitorStep.getDefaultMonitorStep({
          monitorName: args.monitorName,
          monitorType: template.monitorType,
          onlineMonitorStatusId: args.onlineMonitorStatusId,
          offlineMonitorStatusId: args.offlineMonitorStatusId,
          defaultIncidentSeverityId: args.defaultIncidentSeverityId,
          defaultAlertSeverityId: args.defaultAlertSeverityId,
        })
      );
    },
  });
}

function getMessageQueueRecommendations(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  return getMessageQueueAlertTemplatesFor({
    observedSeriesByMetric: context?.messageQueueObservedSeries,
    identity: context?.messageQueueIdentity,
  }).map((template: MessageQueueAlertTemplate) => {
    return normalizeMessageQueueTemplate(template, context);
  });
}

function getAllMessageQueueRecommendations(): Array<MonitorRecommendation> {
  return getAllMessageQueueAlertTemplates().map(
    (template: MessageQueueAlertTemplate) => {
      return normalizeMessageQueueTemplate(template);
    },
  );
}

const messageQueueRecommendations: MonitorRecommendationResourceTypeDefinition =
  {
    resourceType: MonitorRecommendationResourceType.MessageQueue,
    monitorTypes: [MonitorType.Metrics],
    resourceLabel: "Queue",
    identifierFieldName: "messageQueueId",
    icon: IconProp.QueueList,
    getRecommendations: getMessageQueueRecommendations,
    getAllPossibleRecommendations: getAllMessageQueueRecommendations,
  };

export default messageQueueRecommendations;
