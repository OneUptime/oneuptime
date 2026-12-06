import { translationKey } from "../Translator";

/*
 * WHICH KIND OF ONEUPTIME PROCESS A LOG LINE OR A VERSION COMES FROM
 * (#12827, #12796).
 *
 * Every tier of OneUptime's server runs the App image, and APP_ROLE says
 * which tier a process is (App/Utils/AppRole.ts): the app - every feature
 * set, Docker Compose's app container and the Helm chart's app pods - a
 * worker, ingest, a telemetry writer or the status pages. The global probes
 * and the global Runner run images of their own. OneUptime Health >
 * Diagnostic Logs and the support bundle label each line, and each running
 * process, with one of these.
 */
export enum FleetRole {
  App = "app",
  Worker = "worker",
  Ingest = "ingest",
  TelemetryWriter = "telemetry-writer",
  StatusPage = "status-page",
  // The probes this install runs: never a project's own.
  Probe = "probe",
  // The Runner this install runs: never a project's own.
  Runner = "runner",
}

// In the order a page lists them.
export const FLEET_ROLES: ReadonlyArray<FleetRole> = [
  FleetRole.App,
  FleetRole.Worker,
  FleetRole.Ingest,
  FleetRole.TelemetryWriter,
  FleetRole.StatusPage,
  FleetRole.Probe,
  FleetRole.Runner,
];

// The roles of the App image: the server's own processes.
export const SERVER_FLEET_ROLES: ReadonlyArray<FleetRole> = [
  FleetRole.App,
  FleetRole.Worker,
  FleetRole.Ingest,
  FleetRole.TelemetryWriter,
  FleetRole.StatusPage,
];

/*
 * What the Admin Dashboard calls each, as keys of its locale: the names
 * OneUptime Health > Diagnostic Logs already gives the services whose log
 * level it raises.
 */
export const FLEET_ROLE_TITLES: Readonly<Record<FleetRole, string>> = {
  [FleetRole.App]: translationKey("App"),
  [FleetRole.Worker]: translationKey("Worker"),
  [FleetRole.Ingest]: translationKey("Ingest"),
  [FleetRole.TelemetryWriter]: translationKey("Telemetry writer"),
  [FleetRole.StatusPage]: translationKey("Status pages"),
  [FleetRole.Probe]: translationKey("Global probes"),
  [FleetRole.Runner]: translationKey("Global Runner"),
};

export const isFleetRole: (value: unknown) => value is FleetRole = (
  value: unknown,
): value is FleetRole => {
  return FLEET_ROLES.includes(value as FleetRole);
};

/*
 * The role of an App-image process, by its APP_ROLE as App/Utils/AppRole
 * reads it (trimmed, lower-cased, "all" when unset): one this does not know
 * is the app, as AppRole starts every feature set for it.
 */
export const fleetRoleOfAppRole: (appRole: string | undefined) => FleetRole = (
  appRole: string | undefined,
): FleetRole => {
  const role: string = (appRole || "").trim().toLowerCase();

  switch (role) {
    case "worker":
      return FleetRole.Worker;
    case "ingest":
      return FleetRole.Ingest;
    case "telemetry-writer":
      return FleetRole.TelemetryWriter;
    case "status-page":
      return FleetRole.StatusPage;
    default:
      return FleetRole.App;
  }
};
