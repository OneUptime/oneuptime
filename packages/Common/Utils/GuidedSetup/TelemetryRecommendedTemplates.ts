import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";

/*
 * WHICH MONITORS THE TELEMETRY SETUP OFFERS A SERVICE, BY ITS FIRST DATA.
 *
 * Kept apart from ServiceMonitorRecords, which builds the monitors from
 * the recommendation catalog and with it every monitor type's alert
 * templates (#12704). The setup's page reads which ones to offer from
 * here as it draws, and loads the catalog with the step that creates
 * them. ServiceMonitorRecords exports these as well.
 */

/*
 * The monitors offered, by their Service catalog template ids
 * (Common/Types/Monitor/ServiceAlertTemplates), in this order: one for
 * each thing a newcomer asks first - is it failing, is it slow, is it
 * throwing - and a spike in its error logs. Each applies to every service,
 * whatever its runtime, and reads one kind of data: a monitor of data the
 * service never sends never fires, and the team believes it is covered
 * (#7146). So each is offered once the project's first data of a kind it
 * reads has arrived (`readsFirstDataOf`, the activation milestones):
 *
 *   - Error Burst counts error spans: traces;
 *   - High Request Latency reads http.server.request.duration: metrics;
 *   - Unhandled Exceptions counts exceptions, which come with traces and
 *     with logs;
 *   - Error Log Spike counts error logs: logs.
 *
 * The project's first data stands for the service's: a new project's first
 * service is the only one that sent anything, and a busy project, which has
 * every kind, is offered all four, as before. A project whose first data is
 * not known (none kept, or the read failed) is offered the three the setup
 * always offered.
 */
export interface TelemetryRecommendedTemplate {
  templateId: string;
  readsFirstDataOf: ReadonlyArray<ActivationMilestone>;
}

export const TELEMETRY_RECOMMENDED_TEMPLATES: ReadonlyArray<TelemetryRecommendedTemplate> =
  [
    {
      templateId: "service-error-burst",
      readsFirstDataOf: [ActivationMilestone.FirstTracesReceived],
    },
    {
      templateId: "service-latency-p95",
      readsFirstDataOf: [ActivationMilestone.FirstMetricsReceived],
    },
    {
      templateId: "service-unhandled-exceptions",
      readsFirstDataOf: [
        ActivationMilestone.FirstExceptionsReceived,
        ActivationMilestone.FirstTracesReceived,
        ActivationMilestone.FirstLogsReceived,
      ],
    },
    {
      templateId: "service-error-log-spike",
      readsFirstDataOf: [ActivationMilestone.FirstLogsReceived],
    },
  ];

// What a project whose first data is not known is offered.
export const TELEMETRY_RECOMMENDED_TEMPLATE_IDS: ReadonlyArray<string> = [
  "service-error-burst",
  "service-latency-p95",
  "service-unhandled-exceptions",
];

// The first-data marks the offer is read from, each once.
export const TELEMETRY_RECOMMENDATION_MILESTONES: ReadonlyArray<ActivationMilestone> =
  Array.from(
    new Set<ActivationMilestone>(
      TELEMETRY_RECOMMENDED_TEMPLATES.flatMap(
        (
          template: TelemetryRecommendedTemplate,
        ): ReadonlyArray<ActivationMilestone> => {
          return template.readsFirstDataOf;
        },
      ),
    ),
  );

/*
 * The template ids offered, in the setup's order, for the project's first
 * data (null: not known).
 */
export const getTelemetryRecommendedTemplateIds: (
  reached: ReadonlyArray<ActivationMilestone> | null | undefined,
) => Array<string> = (
  reached: ReadonlyArray<ActivationMilestone> | null | undefined,
): Array<string> => {
  const offered: Array<string> = TELEMETRY_RECOMMENDED_TEMPLATES.filter(
    (template: TelemetryRecommendedTemplate): boolean => {
      return template.readsFirstDataOf.some(
        (milestone: ActivationMilestone): boolean => {
          return (reached || []).includes(milestone);
        },
      );
    },
  ).map((template: TelemetryRecommendedTemplate): string => {
    return template.templateId;
  });

  return offered.length > 0 ? offered : [...TELEMETRY_RECOMMENDED_TEMPLATE_IDS];
};
