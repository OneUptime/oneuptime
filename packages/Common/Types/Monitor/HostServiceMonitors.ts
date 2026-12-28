import ColumnLength from "../Database/ColumnLength";
import BadDataException from "../Exception/BadDataException";
import { JSONObject } from "../JSON";
import ObjectID from "../ObjectID";
import { MetricMonitorQueryLanguage } from "./MonitorStepMetricMonitor";
import MonitorType from "./MonitorType";

/*
 * WHICH MONITORS WATCH A SERVICE ON A HOST: THE SERVICES, AND THE QUESTION
 * (#10296, #12433).
 *
 * A host's Windows service page and its systemd unit page list the monitors
 * that already watch the service (Common/Utils/Monitor/HostServiceMonitorMatch
 * says which do). The server decides it (#12433): the page posts the service
 * and its host to POST /monitor/host-service-monitors and gets back the
 * monitors that watch it, by name, among those the caller may read, without
 * their steps (Server/Utils/Monitor/HostServiceMonitorsQuery). The page used
 * to read every Host and Metrics monitor of the project with all of its
 * steps and match them in the browser.
 *
 * The metric and attribute names are the host's collector's, as ingest
 * stores them; the service pages read them under their own names
 * (Dashboard Pages/Host/Utils/WindowsServices and SystemdUnits), and a test
 * holds the two to the same words. Plain logic, so the server, the page and
 * their tests share it.
 */

export enum HostServiceKind {
  WindowsService = "WindowsService",
  SystemdUnit = "SystemdUnit",
}

/*
 * What a service's state is on each kind of host: the metric, the attribute
 * that names the service (as ingest stores it), what a monitor's query
 * narrows the metric to besides, and the value that says it is running. Any
 * other value says it is not (Not Equal To it).
 */
export interface HostServiceStateDefinition {
  metricName: string;
  nameAttribute: string;
  stateAttributes: Record<string, string>;
  runningValue: number;
  // The query's variable, which the criteria compare.
  metricAlias: string;
}

// Stamped on every series by the collector's `resourcedetection`; Host.hostIdentifier.
export const HOST_SERVICE_HOST_NAME_ATTRIBUTE: string = "resource.host.name";

// A systemd unit's state set: one series for each active state, by this attribute.
export const SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE: string =
  "systemd.unit.active_state";

// The unit states systemd defines, in the order the receiver lists them.
export const SYSTEMD_UNIT_ACTIVE_STATES: ReadonlyArray<string> = [
  "active",
  "reloading",
  "inactive",
  "failed",
  "activating",
  "deactivating",
  "maintenance",
  "refreshing",
];

export const HOST_SERVICE_STATES: Record<
  HostServiceKind,
  HostServiceStateDefinition
> = {
  [HostServiceKind.WindowsService]: {
    // One gauge per service, named by its datapoint attribute `name`.
    metricName: "windows.service.status",
    nameAttribute: "name",
    stateAttributes: {},
    // SERVICE_RUNNING; every other state is below it (1-3) or above it (5-7).
    runningValue: 4,
    metricAlias: "service_status",
  },
  [HostServiceKind.SystemdUnit]: {
    // A state set per unit, named by its resource attribute.
    metricName: "systemd.unit.state",
    nameAttribute: "resource.systemd.unit.name",
    stateAttributes: { [SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE]: "active" },
    // 1 while the unit is active, 0 in every other state.
    runningValue: 1,
    metricAlias: "unit_active",
  },
};

// The kinds of monitor that can read a service's state.
export const HOST_SERVICE_MONITOR_TYPES: Array<MonitorType> = [
  MonitorType.Host,
  MonitorType.Metrics,
];

// The service, and the host it runs on.
export interface HostServiceMonitorSubject {
  kind: HostServiceKind;
  // As the host's collector reports it.
  serviceName: string;
  // The host's id, and its host.name.
  hostId: string;
  hostIdentifier: string;
  // How Windows starts it (auto_start), when the page knows: a monitor may read only some.
  startupMode?: string | undefined;
}

/*
 * What a monitor's stored steps hold when one of them may read the
 * service's state: the state metric's name, as a query built in the form
 * stores it ("metricName":"windows.service.status"), or the PromQL query
 * language, whose expression may name the metric any way the engine reads
 * it (windows_service_status, a quoted name, a pattern). A monitor whose
 * steps hold neither cannot watch the service; one that holds either is a
 * candidate, never a match.
 */
export function getHostServiceMonitorSearchTexts(
  kind: HostServiceKind,
): Array<string> {
  return [
    `"${HOST_SERVICE_STATES[kind].metricName}"`,
    `"${MetricMonitorQueryLanguage.PromQL}"`,
  ];
}

// Where a service's page asks, under the Monitor API's path.
export const HOST_SERVICE_MONITORS_PATH: string = "/host-service-monitors";

// The longest service name or host name a request may name.
export const MAX_HOST_SERVICE_SUBJECT_LENGTH: number = ColumnLength.LongText;

function readText(body: Record<string, unknown>, key: string): string {
  const value: unknown = body[key];

  if (typeof value !== "string") {
    throw new BadDataException(`The request must say ${key}, as text.`);
  }

  if (value.length > MAX_HOST_SERVICE_SUBJECT_LENGTH) {
    throw new BadDataException(
      `${key} must be at most ${MAX_HOST_SERVICE_SUBJECT_LENGTH} characters.`,
    );
  }

  return value;
}

/*
 * The service and host a request names: a kind of service, the service's
 * name, the host's id and its host name. Anything else is refused.
 */
export function readHostServiceMonitorsRequest(
  body: unknown,
): HostServiceMonitorSubject {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    throw new BadDataException(
      "The request must name the service and its host.",
    );
  }

  const fields: Record<string, unknown> = body as Record<string, unknown>;
  const kind: unknown = fields["kind"];

  if (
    typeof kind !== "string" ||
    !(Object.values(HostServiceKind) as Array<string>).includes(kind)
  ) {
    throw new BadDataException(
      `The request must say which kind of service it names (kind: ${Object.values(HostServiceKind).join(" or ")}).`,
    );
  }

  const serviceName: string = readText(fields, "serviceName");

  if (!serviceName) {
    throw new BadDataException("The request must name the service.");
  }

  const hostId: string = readText(fields, "hostId");

  if (!ObjectID.isValidUUID(hostId)) {
    throw new BadDataException("The request must name the host by its id.");
  }

  return {
    kind: kind as HostServiceKind,
    serviceName: serviceName,
    hostId: hostId,
    hostIdentifier: readText(fields, "hostIdentifier"),
  };
}

// Why the page cannot tell whether a monitor watches the service.
export interface HostServiceMonitorDoubtJSON {
  uncertainLabels: Array<string>;
}

// A monitor of the answer: what the page links, names and shows the status of.
export interface HostServiceMonitorMatchJSON {
  // As the list route writes a monitor (DatabaseBaseModel.toJSON), without its steps.
  monitor: JSONObject;
  isForThisService: boolean;
  doubt?: HostServiceMonitorDoubtJSON | undefined;
}

// The answer: the monitors that watch the service, by name.
export interface HostServiceMonitorsAnswerJSON {
  matches: Array<HostServiceMonitorMatchJSON>;
}

function readDoubt(value: unknown): HostServiceMonitorDoubtJSON | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const labels: unknown = (value as Record<string, unknown>)["uncertainLabels"];

  return {
    uncertainLabels: Array.isArray(labels)
      ? labels.filter((label: unknown): label is string => {
          return typeof label === "string";
        })
      : [],
  };
}

/*
 * The matches an answer holds, in its order. Anything that is not one (no
 * monitor, a monitor without an id) is left out.
 */
export function readHostServiceMonitorsAnswer(
  data: unknown,
): Array<HostServiceMonitorMatchJSON> {
  const matches: unknown =
    data && typeof data === "object" && !Array.isArray(data)
      ? (data as Record<string, unknown>)["matches"]
      : undefined;

  if (!Array.isArray(matches)) {
    return [];
  }

  const read: Array<HostServiceMonitorMatchJSON> = [];

  for (const match of matches) {
    if (!match || typeof match !== "object" || Array.isArray(match)) {
      continue;
    }

    const entry: Record<string, unknown> = match as Record<string, unknown>;
    const monitor: unknown = entry["monitor"];

    if (!monitor || typeof monitor !== "object" || Array.isArray(monitor)) {
      continue;
    }

    const id: unknown = (monitor as Record<string, unknown>)["_id"];

    if (typeof id !== "string" || !ObjectID.isValidUUID(id)) {
      continue;
    }

    const doubt: HostServiceMonitorDoubtJSON | undefined = readDoubt(
      entry["doubt"],
    );

    read.push({
      monitor: monitor as JSONObject,
      isForThisService: entry["isForThisService"] === true,
      ...(doubt ? { doubt: doubt } : {}),
    });
  }

  return read;
}
