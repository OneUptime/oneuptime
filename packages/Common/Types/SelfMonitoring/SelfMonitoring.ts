import { JSONObject } from "../JSON";

/*
 * ONEUPTIME WATCHING ITSELF, SET UP IN ONE CLICK (#12833).
 *
 * Sending OneUptime's own metrics, traces and logs to a project took an
 * edit of config.env or of the Helm values, and a restart of every service:
 * the OTLP endpoint, an ingestion key in its headers, and on Docker Compose
 * a switch for each service. So a master admin turns it on from the Admin
 * Dashboard instead (Settings > Monitor This OneUptime). That makes, or
 * finds again, a project named SELF_MONITORING_PROJECT_NAME with a Server
 * ingestion key, a dashboard made from the OneUptime template, and a
 * monitor for each of the alerts to start from that the docs and the Helm
 * chart's PrometheusRule share (SelfMonitoringAlertRules). The settings are
 * kept in the server's GlobalConfig (selfMonitoring):
 *
 *   - the app, the worker and the rest of the App's services read them
 *     every minute and send to the app's own address, with the key, as
 *     long as they are on (Server/Utils/SelfMonitoring/SelfMonitoringWatcher);
 *   - the global probes are told the key in their /alive answer, every
 *     minute, and send to the address they reach OneUptime at.
 *
 * Nothing is restarted to turn it on or off, and an OTLP endpoint set in a
 * service's environment (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT) still wins:
 * that service sends where it says, as before.
 *
 * Everything sent this way is marked: the resource attribute
 * SELF_TELEMETRY_RESOURCE_ATTRIBUTE is true, and each request carries the
 * header SELF_TELEMETRY_HEADER. Its logs are capped at INFO: at DEBUG,
 * OneUptime logs as it takes telemetry in, so the logs it sent itself would
 * make more logs, and those more again.
 */

// The project made to watch this OneUptime, when there is none to use again.
export const SELF_MONITORING_PROJECT_NAME: string = "OneUptime (this instance)";

// The Server ingestion key OneUptime's own services send with.
export const SELF_MONITORING_INGESTION_KEY_NAME: string =
  "OneUptime (this instance)";

// The dashboard made from the OneUptime template in that project.
export const SELF_MONITORING_DASHBOARD_NAME: string = "OneUptime";

/*
 * Admin Dashboard > Settings > Monitor This OneUptime, over HTTP, under
 * the App's API (/api): GET what it is now, POST { enabled } to turn it on
 * or off. Master admins signed in only (App/API/AdminSelfMonitoring).
 */
export const SELF_MONITORING_SETTINGS_ROUTE: string = "/admin/self-monitoring";

// The resource attribute every metric, span and log OneUptime sends about itself carries, true.
export const SELF_TELEMETRY_RESOURCE_ATTRIBUTE: string = "oneuptime.self";

/*
 * The header each of those requests carries, "true", so the ingest side
 * knows one without reading its body: it writes no line of its own at
 * DEBUG for it (OtelRequestMiddleware).
 */
export const SELF_TELEMETRY_HEADER: string = "x-oneuptime-self-telemetry";

/*
 * What a global probe's /alive is answered with while it is on: the
 * ingestion key to send with, under this field. A project's own probe is
 * never told: its project runs it, on its own machines.
 */
export const SELF_MONITORING_PROBE_ANSWER_FIELD: string = "selfMonitoring";

// How often the App's services read the settings, so a change reaches them within a minute.
export const SELF_MONITORING_READ_INTERVAL_IN_MS: number = 60 * 1000;

/*
 * The settings, as the server keeps them (GlobalConfig.selfMonitoring).
 * What was made is kept while it is off, so turning it on again uses the
 * same project, key, dashboard and monitors.
 */
export interface SelfMonitoringSettings {
  // Whether OneUptime's services send to the project now.
  enabled: boolean;
  projectId: string | null;
  telemetryIngestionKeyId: string | null;
  dashboardId: string | null;
  monitorIds: Array<string>;
  // When a master admin last turned it on or off (ISO 8601), and who.
  changedAt: string | null;
  changedByUserId: string | null;
}

export const DEFAULT_SELF_MONITORING_SETTINGS: SelfMonitoringSettings = {
  enabled: false,
  projectId: null,
  telemetryIngestionKeyId: null,
  dashboardId: null,
  monitorIds: [],
  changedAt: null,
  changedByUserId: null,
};

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return trimmed.length > 0 ? trimmed : null;
};

/*
 * The settings from what the server keeps, the defaults for what it does
 * not: nothing kept, or a value of another shape, reads as off.
 */
export const readSelfMonitoringSettings: (
  value: unknown,
) => SelfMonitoringSettings = (value: unknown): SelfMonitoringSettings => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { ...DEFAULT_SELF_MONITORING_SETTINGS, monitorIds: [] };
  }

  const json: JSONObject = value as JSONObject;
  const monitorIds: Array<string> = Array.isArray(json["monitorIds"])
    ? (json["monitorIds"] as Array<unknown>)
        .map(readText)
        .filter((id: string | null): id is string => {
          return id !== null;
        })
    : [];

  return {
    enabled: json["enabled"] === true,
    projectId: readText(json["projectId"]),
    telemetryIngestionKeyId: readText(json["telemetryIngestionKeyId"]),
    dashboardId: readText(json["dashboardId"]),
    monitorIds: Array.from(new Set<string>(monitorIds)),
    changedAt: readText(json["changedAt"]),
    changedByUserId: readText(json["changedByUserId"]),
  };
};

export const toSelfMonitoringSettingsJSON: (
  settings: SelfMonitoringSettings,
) => JSONObject = (settings: SelfMonitoringSettings): JSONObject => {
  return {
    enabled: settings.enabled,
    projectId: settings.projectId,
    telemetryIngestionKeyId: settings.telemetryIngestionKeyId,
    dashboardId: settings.dashboardId,
    monitorIds: [...settings.monitorIds],
    changedAt: settings.changedAt,
    changedByUserId: settings.changedByUserId,
  };
};

// What a global probe's /alive is answered with while it is on.
export const toSelfMonitoringProbeAnswer: (
  ingestionKey: string,
) => JSONObject = (ingestionKey: string): JSONObject => {
  return {
    [SELF_MONITORING_PROBE_ANSWER_FIELD]: {
      ingestionKey: ingestionKey,
    },
  };
};

/*
 * The ingestion key an /alive answer tells a probe to send with, or null:
 * off, an answer from a server older than #12833, or one of another shape.
 */
export const readSelfMonitoringFromAnswer: (
  answer: unknown,
) => string | null = (answer: unknown): string | null => {
  if (!answer || typeof answer !== "object" || Array.isArray(answer)) {
    return null;
  }

  const field: unknown = (answer as JSONObject)[
    SELF_MONITORING_PROBE_ANSWER_FIELD
  ];

  if (!field || typeof field !== "object" || Array.isArray(field)) {
    return null;
  }

  return readText((field as JSONObject)["ingestionKey"]);
};

// A record OneUptime made for it, as the page links to it.
export interface SelfMonitoringRecord {
  id: string;
  name: string;
}

// A service of OneUptime's that sent telemetry to the project, and when it last did.
export interface SelfMonitoringService {
  name: string;
  lastSeenAt: string | null;
}

/*
 * The heartbeat OneUptime sends someone outside it (SELF_HEARTBEAT_URL,
 * #12784): what the page recommends beside watching itself, since a
 * OneUptime that stops cannot say so itself.
 */
export interface SelfMonitoringOutsideHeartbeat {
  // The host it calls; null when SELF_HEARTBEAT_URL is not set.
  host: string | null;
  // When the last one was sent; null when none was, or it could not be read.
  lastSentAt: string | null;
  // Whether that one was answered with a 2xx; null when none was sent.
  lastAnswered: boolean | null;
  // What it was answered; null when nothing answered it, or none was sent.
  lastStatusCode: number | null;
}

/*
 * What Admin Dashboard > Settings > Monitor This OneUptime shows, as the
 * App answers GET SELF_MONITORING_SETTINGS_ROUTE, and the POST that turns
 * it on or off.
 */
export interface SelfMonitoringStatus {
  // False on OneUptime Cloud, which its own team watches.
  isAvailable: boolean;
  enabled: boolean;
  changedAt: string | null;
  // The master admin who last turned it on or off: their name, or email.
  changedBy: string | null;
  // What it made, while they are there: null, or none, once deleted.
  project: SelfMonitoringRecord | null;
  dashboard: SelfMonitoringRecord | null;
  monitors: Array<SelfMonitoringRecord>;
  ingestionKey: SelfMonitoringRecord | null;
  // Whether that key can be sent with: there, turned on, and not expired.
  isIngestionKeyUsable: boolean;
  services: Array<SelfMonitoringService>;
  // Whether the App's environment names an OTLP endpoint, which it sends to instead.
  isEnvironmentEndpointSet: boolean;
  // DISABLE_TELEMETRY_INGESTION: the server takes in no telemetry, its own included.
  isTelemetryIngestionDisabled: boolean;
  heartbeat: SelfMonitoringOutsideHeartbeat;
}

const readRecord: (value: unknown) => SelfMonitoringRecord | null = (
  value: unknown,
): SelfMonitoringRecord | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const id: string | null = readText((value as JSONObject)["id"]);

  if (!id) {
    return null;
  }

  return { id, name: readText((value as JSONObject)["name"]) || id };
};

const readArray: (value: unknown) => Array<unknown> = (
  value: unknown,
): Array<unknown> => {
  return Array.isArray(value) ? value : [];
};

// The status from the App's answer, read defensively: what is missing reads as off, or none.
export const readSelfMonitoringStatus: (
  answer: unknown,
) => SelfMonitoringStatus = (answer: unknown): SelfMonitoringStatus => {
  const json: JSONObject =
    answer && typeof answer === "object" && !Array.isArray(answer)
      ? (answer as JSONObject)
      : {};
  const heartbeat: JSONObject =
    json["heartbeat"] &&
    typeof json["heartbeat"] === "object" &&
    !Array.isArray(json["heartbeat"])
      ? (json["heartbeat"] as JSONObject)
      : {};

  return {
    isAvailable: json["isAvailable"] === true,
    enabled: json["enabled"] === true,
    changedAt: readText(json["changedAt"]),
    changedBy: readText(json["changedBy"]),
    project: readRecord(json["project"]),
    dashboard: readRecord(json["dashboard"]),
    monitors: readArray(json["monitors"])
      .map(readRecord)
      .filter((record: SelfMonitoringRecord | null): boolean => {
        return record !== null;
      }) as Array<SelfMonitoringRecord>,
    ingestionKey: readRecord(json["ingestionKey"]),
    isIngestionKeyUsable: json["isIngestionKeyUsable"] === true,
    services: readArray(json["services"])
      .map((value: unknown): SelfMonitoringService | null => {
        if (!value || typeof value !== "object" || Array.isArray(value)) {
          return null;
        }

        const name: string | null = readText((value as JSONObject)["name"]);

        return name
          ? {
              name,
              lastSeenAt: readText((value as JSONObject)["lastSeenAt"]),
            }
          : null;
      })
      .filter((service: SelfMonitoringService | null): boolean => {
        return service !== null;
      }) as Array<SelfMonitoringService>,
    isEnvironmentEndpointSet: json["isEnvironmentEndpointSet"] === true,
    isTelemetryIngestionDisabled: json["isTelemetryIngestionDisabled"] === true,
    heartbeat: {
      host: readText(heartbeat["host"]),
      lastSentAt: readText(heartbeat["lastSentAt"]),
      lastAnswered:
        typeof heartbeat["lastAnswered"] === "boolean"
          ? (heartbeat["lastAnswered"] as boolean)
          : null,
      lastStatusCode:
        typeof heartbeat["lastStatusCode"] === "number"
          ? (heartbeat["lastStatusCode"] as number)
          : null,
    },
  };
};
