import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";
// The Service type's recommendations alone: no other type's templates (#12734).
import serviceRecommendations from "../../Types/Monitor/Recommendation/Catalog/ServiceRecommendations";
import MonitorRecommendationCreateUtil, {
  MonitorRecommendationCreatePlanItem,
} from "../../Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationNotificationMode,
} from "../../Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * THE MONITORS RECOMMENDED FOR A SERVICE, ONE COPY FOR EVERY WAY IN.
 *
 * "Get alerted on my service" is set up two ways: the telemetry guided
 * setup's step in the Dashboard (#6806, Components/GuidedSetup/Telemetry)
 * and a sentence to Ask AI (#7243, Server/Utils/AI/Toolbox/
 * SetupServiceMonitorTools). Both pick the monitors here, and build them
 * with the Recommendations tab's own plan (MonitorRecommendationCreateUtil),
 * so for the same answers they make the same records:
 *
 *   - which monitors: the Service catalog's templates for the data the
 *     project's first data says arrived (#7146) - or the three the setup
 *     always offered, when that is not known;
 *   - each opens an ALERT, for the team: never an incident on a status
 *     page;
 *   - on the project's operational and offline statuses and its most severe
 *     live incident and alert severities, as a Recommendations tab reads
 *     them.
 *
 * Pure: no database, no React. The Dashboard reads and writes through the
 * model API (TelemetrySetupApi), the server through the services, as the
 * person either way.
 */

/*
 * Which ones the setup offers, by the project's first data: kept apart for
 * the setup's page (TelemetryRecommendedTemplates, #12704).
 */
import { getTelemetryRecommendedTemplateIds } from "./TelemetryRecommendedTemplates";

export {
  TELEMETRY_RECOMMENDATION_MILESTONES,
  TELEMETRY_RECOMMENDED_TEMPLATES,
  TELEMETRY_RECOMMENDED_TEMPLATE_IDS,
  getTelemetryRecommendedTemplateIds,
} from "./TelemetryRecommendedTemplates";
export type { TelemetryRecommendedTemplate } from "./TelemetryRecommendedTemplates";

/*
 * The statuses and severities every recommended monitor is built with,
 * picked from the project: kept apart for the pages that pick them and
 * build no service's monitors (ServiceMonitorDefaults, #12734).
 */
import { ServiceMonitorDefaults } from "./ServiceMonitorDefaults";

export {
  ServiceMonitorDefaultMissing,
  pickServiceMonitorDefaults,
} from "./ServiceMonitorDefaults";
export type { ServiceMonitorDefaults } from "./ServiceMonitorDefaults";

/*
 * The recommended monitors, from the Service catalog, in the setup's order:
 * the ones for the data the project's first data says arrived (#7146), or
 * the setup's three when that is not known (getTelemetryRecommendedTemplateIds).
 */
export const getTelemetryRecommendations: (
  reached?: ReadonlyArray<ActivationMilestone> | null | undefined,
) => Array<MonitorRecommendation> = (
  reached?: ReadonlyArray<ActivationMilestone> | null | undefined,
): Array<MonitorRecommendation> => {
  // What the catalog offers a service (MonitorRecommendationCatalog.getRecommendations).
  const all: Array<MonitorRecommendation> =
    serviceRecommendations.getRecommendations();

  return getTelemetryRecommendedTemplateIds(reached)
    .map((templateId: string): MonitorRecommendation | undefined => {
      return all.find((recommendation: MonitorRecommendation): boolean => {
        return recommendation.templateId === templateId;
      });
    })
    .filter(
      (
        recommendation: MonitorRecommendation | undefined,
      ): recommendation is MonitorRecommendation => {
        return Boolean(recommendation);
      },
    );
};

// The Service catalog's recommendation of a template, offered or not.
export const getServiceRecommendation: (
  templateId: string,
) => MonitorRecommendation | null = (
  templateId: string,
): MonitorRecommendation | null => {
  return (
    serviceRecommendations
      .getRecommendations()
      .find((recommendation: MonitorRecommendation): boolean => {
        return recommendation.templateId === templateId;
      }) || null
  );
};

// The service a monitor is recommended for: its id and its name.
export interface RecommendedService {
  id: string;
  name: string;
}

// What every recommended monitor of the service is built with.
export const buildServiceMonitorArgs: (data: {
  service: RecommendedService;
  defaults: ServiceMonitorDefaults;
}) => MonitorRecommendationArgs = (data: {
  service: RecommendedService;
  defaults: ServiceMonitorDefaults;
}): MonitorRecommendationArgs => {
  return {
    resourceIdentifier: data.service.id,
    onlineMonitorStatusId: data.defaults.onlineMonitorStatusId,
    offlineMonitorStatusId: data.defaults.offlineMonitorStatusId,
    defaultIncidentSeverityId: data.defaults.defaultIncidentSeverityId,
    defaultAlertSeverityId: data.defaults.defaultAlertSeverityId,
    monitorName: data.service.name,
  };
};

/*
 * The monitors picked, as the Recommendations tab makes them, each opening
 * an alert (not an incident): for the team, never on a status page.
 */
export const buildServiceMonitorPlan: (data: {
  service: RecommendedService;
  recommendations: Array<MonitorRecommendation>;
  recommendationIds: Array<string>;
  defaults: ServiceMonitorDefaults;
}) => Array<MonitorRecommendationCreatePlanItem> = (data: {
  service: RecommendedService;
  recommendations: Array<MonitorRecommendation>;
  recommendationIds: Array<string>;
  defaults: ServiceMonitorDefaults;
}): Array<MonitorRecommendationCreatePlanItem> => {
  return MonitorRecommendationCreateUtil.buildCreatePlan({
    recommendations: data.recommendations,
    selectedRecommendationIds: data.recommendationIds,
    args: buildServiceMonitorArgs({
      service: data.service,
      defaults: data.defaults,
    }),
    resourceDisplayName: data.service.name,
    defaultMonitorStatusId: data.defaults.defaultMonitorStatusId,
    notificationSettings: {
      notificationMode: MonitorRecommendationNotificationMode.Alert,
    },
  });
};
