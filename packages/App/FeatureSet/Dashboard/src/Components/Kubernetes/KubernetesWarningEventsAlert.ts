import { KUBERNETES_WARNING_EVENTS_TEMPLATE_ID } from "Common/Types/Monitor/KubernetesEventAlertTemplates";
import {
  MonitorRecommendationResourceType,
  buildRecommendationId,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * WHETHER A CLUSTER'S WARNING EVENTS RAISE ALERTS (the Events page's line).
 *
 * A cluster's Events page lists what Kubernetes warned about; its last line
 * says whether those warnings reach anyone. A Logs monitor that counts the
 * cluster's Warning events does - the Warning Events recommendation
 * (KubernetesEventAlertTemplates), or one somebody built from the docs'
 * recipe - and the line names it. Without one, the line offers to turn the
 * recommendation on: the cluster's Recommendations page, with it selected.
 *
 * Which monitors do is decided on the server (#12433), with the matcher in
 * Common/Types/Monitor/KubernetesWarningEventsMonitors, re-exported here for
 * the page and its tests.
 */

export type { KubernetesWarningEventsMonitorLike } from "Common/Types/Monitor/KubernetesWarningEventsMonitors";
export {
  findKubernetesWarningEventsMonitors,
  isKubernetesWarningEventsFilter,
  isKubernetesWarningEventsMonitor,
} from "Common/Types/Monitor/KubernetesWarningEventsMonitors";

// The Warning Events recommendation, as Recommendations' ?select= names it.
export const KUBERNETES_WARNING_EVENTS_RECOMMENDATION_ID: string =
  buildRecommendationId(
    MonitorRecommendationResourceType.Kubernetes,
    KUBERNETES_WARNING_EVENTS_TEMPLATE_ID,
  );
