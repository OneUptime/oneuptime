/*
 * OUTAGE NOTIFICATIONS: WHAT THEY ARE ABOUT, AND THE WAYS THEY GO (#6879,
 * #12788), by the names the server answers them under.
 *
 * What is told, when and through what is the server's to decide:
 * rust/crates/ou-workers/src/executors/server_alert_subjects (what the
 * server runs on), finding_alerts.rs (OneUptime Health's findings) and
 * server_alert_destinations (the alert destinations).
 */

// In the order the card lists them. SERVER_ALERTS_COPY.subjects says each.
export enum ServerAlertSubject {
  Email = "email",
  SMS = "sms",
  Call = "call",
  Push = "push",
  WhatsApp = "whatsapp",
  Telegram = "telegram",
  CustomChannels = "customChannels",
  SlackApp = "slackApp",
  MicrosoftTeamsApp = "microsoftTeamsApp",
  GlobalProbes = "globalProbes",
  GlobalProbesBehind = "globalProbesBehind",
  GlobalProbesDisconnected = "globalProbesDisconnected",
  GlobalRunners = "globalRunners",
  ProbeWorkRefused = "probeWorkRefused",
  BackgroundWork = "backgroundWork",
  ValkeyPressure = "valkeyPressure",
  PostgresConnections = "postgresConnections",
  ClickhouseBackpressure = "clickhouseBackpressure",
  ClickhouseDisk = "clickhouseDisk",
  Backups = "backups",
  // What OneUptime Health finds to fix that nothing above tells.
  HealthFindings = "healthFindings",
}

export enum ServerAlertCondition {
  Working = "working",
  Failing = "failing",
}

export enum ServerAlertChannel {
  Push = "push",
  SMS = "sms",
  // The Admin Notification Email.
  Email = "email",
  // The alert destinations master admins added (#12789).
  Destinations = "destinations",
  // Each master admin's own email, when nothing else took the message (#12787).
  MasterAdmins = "masterAdmins",
}

/*
 * Whether master admins get them as push notifications while nobody chose:
 * yes on a self-hosted server, no on OneUptime Cloud.
 */
export const isServerAlertPushOnByDefault: (
  isBillingEnabled: boolean,
) => boolean = (isBillingEnabled: boolean): boolean => {
  return !isBillingEnabled;
};
