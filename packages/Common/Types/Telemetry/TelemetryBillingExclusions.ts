import ServiceType from "./ServiceType";

/*
 * Entity types whose rows are never billed as ingested telemetry volume.
 *
 * Monitor rows are OneUptime's own synthetic / ping / API probe readings,
 * billed via monitor plans rather than telemetry GB.
 *
 * Alert / Incident / SLO / Data Observability rows are OneUptime's own operational
 * data written into the project's metric tables: an SLO evaluation posts its
 * oneuptime.slo.* readings every few minutes, and Data Observability its
 * oneuptime.data.table.* readings for every table it watches. Billing those
 * as customer telemetry would charge a project for creating an SLO, or for
 * connecting a database.
 */
export const TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES: ReadonlyArray<ServiceType> =
  [
    ServiceType.Monitor,
    ServiceType.Alert,
    ServiceType.Incident,
    ServiceType.ServiceLevelObjective,
    ServiceType.DataStore,
    ServiceType.DataPipeline,
    ServiceType.DataProduct,
    ServiceType.DataReconciliation,
    ServiceType.DataBiConnection,
    // An Esper connection's readings of its devices' check-ins (#9835).
    ServiceType.DeviceManagementConnection,
  ];

export type IsTelemetryBillingExcludedEntityTypeFunction = (
  primaryEntityType: string | null | undefined,
) => boolean;

/*
 * Legacy rows with no primaryEntityType are real Services, so a missing type
 * is always billable.
 */
export const isTelemetryBillingExcludedEntityType: IsTelemetryBillingExcludedEntityTypeFunction =
  (primaryEntityType: string | null | undefined): boolean => {
    if (!primaryEntityType) {
      return false;
    }

    return TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES.includes(
      primaryEntityType as ServiceType,
    );
  };
