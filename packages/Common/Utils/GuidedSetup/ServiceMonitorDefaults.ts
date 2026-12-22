import ObjectID from "../../Types/ObjectID";

/*
 * WHAT EVERY RECOMMENDED MONITOR IS BUILT WITH, PICKED FROM THE PROJECT.
 *
 * The statuses and severities a recommended monitor's step names, as a
 * Recommendations tab, the telemetry setup and Ask AI pick them
 * (ServiceMonitorRecords re-exports them). Kept apart from the monitors
 * themselves, which are built from alert templates: the pages that offer
 * one type's alerts pick these too, and load no service's templates for
 * them (#12734).
 */

// The ids every recommended monitor's step is built with.
export interface ServiceMonitorDefaults {
  onlineMonitorStatusId: ObjectID;
  offlineMonitorStatusId: ObjectID;
  defaultMonitorStatusId: ObjectID;
  defaultIncidentSeverityId: ObjectID;
  defaultAlertSeverityId: ObjectID;
}

// What is missing for a recommended monitor to be built in a project.
export enum ServiceMonitorDefaultMissing {
  OperationalStatus = "OperationalStatus",
  OfflineStatus = "OfflineStatus",
  IncidentSeverity = "IncidentSeverity",
  AlertSeverity = "AlertSeverity",
}

/*
 * The defaults from the project's statuses (in their priority order) and
 * live severities (in their order), as a Recommendations tab picks them
 * (loadMonitorRecommendationProjectSetup): the first operational and the
 * first offline status, the first incident and alert severity. What is
 * missing, when one is.
 */
export const pickServiceMonitorDefaults: (data: {
  statuses: ReadonlyArray<{
    id?: ObjectID | null | undefined;
    isOperationalState?: boolean | undefined;
    isOfflineState?: boolean | undefined;
  }>;
  incidentSeverities: ReadonlyArray<{ id?: ObjectID | null | undefined }>;
  alertSeverities: ReadonlyArray<{ id?: ObjectID | null | undefined }>;
}) =>
  | { defaults: ServiceMonitorDefaults }
  | { missing: ServiceMonitorDefaultMissing } = (data: {
  statuses: ReadonlyArray<{
    id?: ObjectID | null | undefined;
    isOperationalState?: boolean | undefined;
    isOfflineState?: boolean | undefined;
  }>;
  incidentSeverities: ReadonlyArray<{ id?: ObjectID | null | undefined }>;
  alertSeverities: ReadonlyArray<{ id?: ObjectID | null | undefined }>;
}):
  | { defaults: ServiceMonitorDefaults }
  | { missing: ServiceMonitorDefaultMissing } => {
  const online: ObjectID | null | undefined = data.statuses.find(
    (status: { isOperationalState?: boolean | undefined }): boolean => {
      return Boolean(status.isOperationalState);
    },
  )?.id;
  const offline: ObjectID | null | undefined = data.statuses.find(
    (status: { isOfflineState?: boolean | undefined }): boolean => {
      return Boolean(status.isOfflineState);
    },
  )?.id;
  const incidentSeverity: ObjectID | null | undefined =
    data.incidentSeverities[0]?.id;
  const alertSeverity: ObjectID | null | undefined =
    data.alertSeverities[0]?.id;

  if (!online) {
    return { missing: ServiceMonitorDefaultMissing.OperationalStatus };
  }

  if (!offline) {
    return { missing: ServiceMonitorDefaultMissing.OfflineStatus };
  }

  if (!incidentSeverity) {
    return { missing: ServiceMonitorDefaultMissing.IncidentSeverity };
  }

  if (!alertSeverity) {
    return { missing: ServiceMonitorDefaultMissing.AlertSeverity };
  }

  return {
    defaults: {
      onlineMonitorStatusId: new ObjectID(online.toString()),
      offlineMonitorStatusId: new ObjectID(offline.toString()),
      defaultMonitorStatusId: new ObjectID(online.toString()),
      defaultIncidentSeverityId: new ObjectID(incidentSeverity.toString()),
      defaultAlertSeverityId: new ObjectID(alertSeverity.toString()),
    },
  };
};
