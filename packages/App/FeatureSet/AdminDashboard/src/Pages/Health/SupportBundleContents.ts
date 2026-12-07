import { translationKey } from "Common/Types/Translator";

/*
 * WHAT THE SUPPORT BUNDLE HOLDS, AS OneUptime Health > Support Bundle
 * LISTS IT BEFORE IT IS DOWNLOADED (#12796).
 *
 * Each line stands for one or more of the bundle's top-level keys (GET
 * /admin/health/support-bundle, App/API/AdminHealth.ts), so an admin knows
 * exactly what leaves the install. A test reads the bundle the route
 * answers and holds each of its keys to exactly one line here: a section
 * added to the bundle is listed here, or the test fails. What can hold
 * personal data says so - the visitor addresses by name.
 */
export interface SupportBundleContent {
  // The bundle's top-level keys this line stands for.
  keys: ReadonlyArray<string>;
  title: string;
}

export const SUPPORT_BUNDLE_CONTENTS: ReadonlyArray<SupportBundleContent> = [
  {
    keys: ["generatedAt", "instance"],
    title: translationKey("Instance version & build"),
  },
  {
    keys: ["runningProcesses"],
    title: translationKey(
      "Every running OneUptime process with its host & version, and Valkey's version",
    ),
  },
  {
    keys: ["processes"],
    title: translationKey(
      "Every server process's release, memory & restarts, and the boots that ended in the last day",
    ),
  },
  {
    keys: ["versions"],
    title: translationKey("Every part of OneUptime and the release it runs"),
  },
  {
    keys: ["runtime"],
    title: translationKey("Runtime & resource usage"),
  },
  {
    /*
     * Every setting with where its value comes from (#12879), the outbound
     * proxy without its password (#12973), and your own certificate
     * authorities, never their contents (#12974).
     */
    keys: [
      "config",
      "configWarnings",
      "settings",
      "outboundProxy",
      "trustedCaCertificates",
    ],
    title: translationKey("Effective configuration (secrets redacted)"),
  },
  {
    keys: ["adminDashboardSettings"],
    title: translationKey(
      "Admin Dashboard settings: switches, kinds & numbers, never addresses or secrets",
    ),
  },
  {
    keys: ["doctor", "network", "tlsCertificates"],
    title: translationKey(
      "Health checks, the last Network check & TLS certificates",
    ),
  },
  {
    /*
     * Network & domains as its page shows it (#12982): what the proxy in
     * front lets through, the visitor addresses several people signed in
     * from, every project's custom domains counted, and each outbound
     * service.
     */
    keys: ["networkAndDomains"],
    title: translationKey(
      "Network & domains: your address, visitor IP addresses several people signed in from, custom domains & outbound services",
    ),
  },
  {
    keys: ["doctorHistory"],
    title: translationKey(
      "What needed attention in the last 30 days, and what changed on the server",
    ),
  },
  {
    // The Delivery page's numbers, the last 24 hours by the hour (#12948).
    keys: ["notificationDelivery"],
    title: translationKey(
      "How every project's notifications went in the last hour and the last 24 hours.",
    ),
  },
  {
    keys: ["twilioCallbacks"],
    title: translationKey(
      "Twilio's callbacks refused in the last day, and the SMS & calls still waiting for theirs",
    ),
  },
  {
    keys: ["visitorAddresses"],
    title: translationKey(
      "Visitor IP addresses that several people signed in from",
    ),
  },
  {
    keys: ["globalProbesBehind", "probeWorkRefusals", "probeFleetDiagnostics"],
    title: translationKey("Global probes' lag, refused work & diagnostics"),
  },
  {
    keys: ["components"],
    title: translationKey("Component health & datastore capacity"),
  },
  {
    keys: ["capacity"],
    title: translationKey(
      "This server's limits, their last 30 days & when each runs out",
    ),
  },
  {
    keys: ["migrations"],
    title: translationKey("Database migration status"),
  },
  {
    keys: ["queueDiagnostics"],
    title: translationKey(
      "Queue stats & failed jobs (full body, options & logs)",
    ),
  },
  {
    keys: ["logs"],
    title: translationKey("Application, Postgres, ClickHouse & Valkey logs"),
  },
  {
    keys: ["history", "receivingHistory"],
    title: translationKey(
      "The last 30 days of health history: instance logs, outages & lost telemetry",
    ),
  },
  {
    keys: [
      "postgresDiagnostics",
      "postgresClusterHealth",
      "postgresSessionDiagnostics",
      "postgresReadReplica",
    ],
    title: translationKey("Postgres diagnostics (connections, table stats)"),
  },
  {
    keys: ["clickhouseDiagnostics", "clickhouseTelemetryIngestion"],
    title: translationKey("ClickHouse diagnostics (mutations, parts)"),
  },
  {
    keys: ["postgres", "clickhouse"],
    title: translationKey("Postgres & ClickHouse schema (structure only)"),
  },
];
