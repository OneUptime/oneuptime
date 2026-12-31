import { PluralTemplate, translationKey } from "Common/Types/Translator";

/*
 * THE WORDS OF ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME (#12833).
 *
 * Kept free of React so the page and its tests read these exact strings.
 * Each is a key of the Admin Dashboard's locales, in every language.
 */

export const SELF_MONITORING_PAGE_TEST_ID: string = "self-monitoring-page";
export const SELF_MONITORING_SWITCH_TEST_ID: string = "self-monitoring-switch";
export const SELF_MONITORING_CHANGED_TEST_ID: string =
  "self-monitoring-changed";
export const SELF_MONITORING_MADE_TEST_ID: string = "self-monitoring-made";
export const SELF_MONITORING_SERVICES_TEST_ID: string =
  "self-monitoring-services";
export const SELF_MONITORING_ENVIRONMENT_TEST_ID: string =
  "self-monitoring-environment-endpoint";
export const SELF_MONITORING_INGESTION_STOPPED_TEST_ID: string =
  "self-monitoring-ingestion-stopped";
export const SELF_MONITORING_KEY_UNUSABLE_TEST_ID: string =
  "self-monitoring-key-unusable";
export const SELF_MONITORING_ON_CLOUD_TEST_ID: string =
  "self-monitoring-on-cloud";
export const SELF_MONITORING_HEARTBEAT_TEST_ID: string =
  "self-monitoring-heartbeat";

// The docs page: how it works, what it sends, the alerts it starts with, and watching from outside.
export const SELF_MONITORING_GUIDE: string =
  "/docs/self-hosted/monitor-oneuptime";

// A service heard from within this long is sending: its metrics go every minute.
export const SELF_MONITORING_SENDING_WITHIN_MS: number = 5 * 60 * 1000;

export const SelfMonitoringCopy: {
  cardTitle: string;
  cardDescription: string;
  switchTitle: string;
  switchOnDescription: string;
  switchOffDescription: string;
  settingUp: string;
  turnedOn: string;
  turnedOff: string;
  changedBy: string;
  changedAt: string;
  madeTitle: string;
  project: string;
  dashboard: string;
  monitors: string;
  ingestionKey: string;
  none: string;
  monitorCount: PluralTemplate;
  keyUsable: string;
  keyUnusable: string;
  servicesTitle: string;
  noServicesYet: string;
  sending: string;
  silent: string;
  lastSeen: string;
  neverSeen: string;
  environmentEndpoint: string;
  ingestionStopped: string;
  keyUnusableNote: string;
  onCloud: string;
  loadError: string;
  heartbeatTitle: string;
  heartbeatDescription: string;
  heartbeatTo: string;
  heartbeatAnswered: string;
  heartbeatRefused: string;
  heartbeatNotAnswered: string;
  heartbeatNoneSentYet: string;
  heartbeatLastSent: string;
  heartbeatNeedsSecret: string;
  heartbeatNotSetUp: string;
  readTheGuide: string;
  openSettings: string;
} = {
  cardTitle: translationKey("Monitor This OneUptime"),
  cardDescription: translationKey(
    "Watch this OneUptime from a project of its own: its metrics, traces and logs, with a dashboard and alerts made for them. Nothing is restarted.",
  ),
  switchTitle: translationKey("Send OneUptime's Own Telemetry"),
  // What "on" does.
  switchOnDescription: translationKey(
    "Every OneUptime service and global probe sends its metrics, traces and logs (INFO and above) to the project below.",
  ),
  // What turning it on will do.
  switchOffDescription: translationKey(
    "Turning this on makes a project with a dashboard and alerts, or uses the one it made before.",
  ),
  settingUp: translationKey(
    "Setting up the project, its dashboard and its monitors…",
  ),
  turnedOn: translationKey(
    "Monitor This OneUptime is on. OneUptime's services start sending within a minute.",
  ),
  turnedOff: translationKey(
    "Monitor This OneUptime is off. OneUptime's services stop sending within a minute.",
  ),
  changedBy: translationKey("Last changed by {{name}} on {{time}}."),
  changedAt: translationKey("Last changed on {{time}}."),
  madeTitle: translationKey("What It Made"),
  project: translationKey("Project"),
  dashboard: translationKey("Dashboard"),
  monitors: translationKey("Monitors"),
  ingestionKey: translationKey("Ingestion Key"),
  none: translationKey("None"),
  monitorCount: {
    one: "{{count}} monitor",
    other: "{{count}} monitors",
  },
  keyUsable: translationKey("Usable"),
  keyUnusable: translationKey("Unusable"),
  servicesTitle: translationKey("Services Sending to It"),
  noServicesYet: translationKey(
    "No OneUptime service has sent anything to the project yet.",
  ),
  sending: translationKey("Sending"),
  silent: translationKey("Silent"),
  lastSeen: translationKey("Last heard from on {{time}}."),
  neverSeen: translationKey("Not heard from yet."),
  environmentEndpoint: translationKey(
    "This server's environment names an OTLP endpoint (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT), so its services send there instead.",
  ),
  ingestionStopped: translationKey(
    "Telemetry ingestion is stopped on this server (DISABLE_TELEMETRY_INGESTION), so the project receives nothing.",
  ),
  keyUnusableNote: translationKey(
    "The project's ingestion key was deleted, turned off or has expired, so nothing is sent. Turn this off and on again to make a new one.",
  ),
  onCloud: translationKey(
    "Monitor This OneUptime is for a self-hosted OneUptime: OneUptime Cloud is watched by its own team.",
  ),
  loadError: translationKey("Monitor This OneUptime could not be read."),
  heartbeatTitle: translationKey("Watch It From Outside"),
  heartbeatDescription: translationKey(
    "A OneUptime that stops cannot say so itself. Send a heartbeat to another OneUptime, or to OneUptime Cloud, to hear when it stops.",
  ),
  heartbeatTo: translationKey("Heartbeats go to {{host}}."),
  heartbeatAnswered: translationKey("Answered"),
  heartbeatRefused: translationKey("Answered {{status}}"),
  heartbeatNotAnswered: translationKey("Not Answered"),
  heartbeatNoneSentYet: translationKey("None Sent Yet"),
  heartbeatLastSent: translationKey("Last sent on {{time}}."),
  heartbeatNeedsSecret: translationKey(
    "Most likely it requires a secret: set SELF_HEARTBEAT_SECRET, or selfMonitoring.heartbeatSecret in the Helm chart, to one it accepts.",
  ),
  heartbeatNotSetUp: translationKey(
    "No heartbeat is set up: set SELF_HEARTBEAT_URL, or selfMonitoring.heartbeatUrl in the Helm chart, to an Incoming Request monitor's URL.",
  ),
  readTheGuide: translationKey("Read the Guide"),
  openSettings: translationKey("Monitor This OneUptime"),
};
