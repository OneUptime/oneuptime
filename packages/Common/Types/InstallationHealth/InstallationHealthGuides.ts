/*
 * THE GUIDE OF EACH FINDING (#12794).
 *
 * Every finding of OneUptime Health links a guide: the docs section that
 * says what it means, how to confirm it and how to fix it, with the
 * commands for Docker Compose and for Kubernetes. The Admin Dashboard shows
 * it as "Read the guide", and `npm run doctor` and diagnose.sh print it
 * under the finding.
 *
 * A finding with a guide of its own elsewhere in the docs links that one
 * (INSTALLATION_HEALTH_GUIDES); every other links its section of the
 * OneUptime Health page, self-hosted/oneuptime-health.md, below. Each
 * catalogue entry names its guide (INSTALLATION_HEALTH_WORDS), and
 * App/Tests/FeatureSet/Docs/InstallationHealthGuides.test.ts holds each to
 * a section that exists and covers both installs.
 *
 * Paths the server serves itself (/docs/...), so an air-gapped server's
 * admin can open each.
 */

// The OneUptime Health page: one section for each finding without a guide of its own.
export const ONEUPTIME_HEALTH_GUIDE_PAGE: string =
  "/docs/self-hosted/oneuptime-health";

const sectionOf: (anchor: string) => string = (anchor: string): string => {
  return `${ONEUPTIME_HEALTH_GUIDE_PAGE}#${anchor}`;
};

export const ONEUPTIME_HEALTH_GUIDES: {
  postgres: string;
  clickhouse: string;
  valkey: string;
  postgresConnections: string;
  postgresConnectionPool: string;
  postgresLockWaits: string;
  postgresLongTransactions: string;
  postgresTableBloat: string;
  postgresTransactionIdAge: string;
  postgresDisk: string;
  postgresReplicationSlot: string;
  postgresReadReplica: string;
  postgresSessionSettings: string;
  postgresTlsCertificate: string;
  valkeyEvictionPolicy: string;
  valkeyMemory: string;
  valkeyEvictions: string;
  valkeyRejectedConnections: string;
  valkeyPersistence: string;
  valkeyRestarted: string;
  clickhouseInsertBackpressure: string;
  clickhouseMutations: string;
  clickhouseActiveParts: string;
  clickhouseDisk: string;
  clickhouseSchema: string;
  auditLogEntriesNotStored: string;
  startupMigration: string;
  telemetryRefused: string;
  telemetryBufferNearlyFull: string;
  clocks: string;
  probeBatching: string;
  probeIcmp: string;
  probeSyntheticBrowser: string;
  probeReplicaHealth: string;
  probeClock: string;
  probeInternetAccess: string;
  probeAgreement: string;
  globalProbeDisconnected: string;
  sharedVisitorAddress: string;
  liveUpdates: string;
  proxyInFront: string;
  tlsCertificate: string;
  customDomainCertificates: string;
  tlsCertificateVerification: string;
  ownCertificateAuthority: string;
  environmentConfiguration: string;
  masterAdminTwoFactor: string;
  enterpriseLicense: string;
  messagingChannel: string;
  customChannel: string;
  outageNotificationsReachNobody: string;
  onCallPagesFailing: string;
  onCallPolicyRunsNotStarted: string;
  emailBouncesAndSpamComplaints: string;
  workspaceApps: string;
  seenFromTheHostOrTheCluster: string;
  scheduledDoctorStopped: string;
  checksThatCouldNotRun: string;
} = {
  postgres: sectionOf("postgresql-does-not-answer"),
  clickhouse: sectionOf("clickhouse-does-not-answer"),
  // Valkey, and the queue Valkey of VALKEY_QUEUE_HOST.
  valkey: sectionOf("valkey-does-not-answer"),
  postgresConnections: sectionOf("postgresql-connections"),
  // OneUptime's own pool full while PostgreSQL answers (#12767).
  postgresConnectionPool: sectionOf("postgresql-connection-pool"),
  postgresLockWaits: sectionOf("postgresql-lock-waits"),
  // A transaction held open, and a table vacuum has not cleaned (#12771).
  postgresLongTransactions: sectionOf("postgresql-long-transactions"),
  postgresTableBloat: sectionOf("postgresql-table-bloat"),
  postgresTransactionIdAge: sectionOf("postgresql-transaction-id-age"),
  // PostgreSQL's disk, and a slot nothing uses keeping WAL on it (#12766).
  postgresDisk: sectionOf("postgresql-disk"),
  postgresReplicationSlot: sectionOf("postgresql-replication-slot"),
  postgresReadReplica: sectionOf("postgresql-read-replica"),
  postgresSessionSettings: sectionOf("postgresql-session-settings"),
  // PostgreSQL reached over TLS without checking its certificate (#12856).
  postgresTlsCertificate: sectionOf("postgresql-tls-certificate"),
  valkeyEvictionPolicy: sectionOf("valkey-eviction-policy"),
  valkeyMemory: sectionOf("valkey-memory"),
  valkeyEvictions: sectionOf("valkey-key-evictions"),
  valkeyRejectedConnections: sectionOf("valkey-rejected-connections"),
  valkeyPersistence: sectionOf("valkey-persistence"),
  // The Valkey that holds the queues restarted, and whether it kept them (#12773).
  valkeyRestarted: sectionOf("valkey-restarted"),
  clickhouseInsertBackpressure: sectionOf("clickhouse-insert-backpressure"),
  clickhouseMutations: sectionOf("clickhouse-mutations"),
  clickhouseActiveParts: sectionOf("clickhouse-active-parts"),
  clickhouseDisk: sectionOf("clickhouse-disk"),
  // What the ClickHouse schema sync could not change, and a failed startup migration (#12891).
  clickhouseSchema: sectionOf("clickhouse-schema"),
  // Audit log entries ClickHouse refused, kept until retried or discarded (#12933).
  auditLogEntriesNotStored: sectionOf("audit-log-entries-not-stored"),
  startupMigration: sectionOf("startup-migration"),
  // Every project's, one project's, and the further projects'.
  telemetryRefused: sectionOf("telemetry-refused"),
  // The processes' own telemetry buffer on disk (#15526).
  telemetryBufferNearlyFull: sectionOf("telemetry-buffer-nearly-full"),
  clocks: sectionOf("clocks-disagree"),
  probeBatching: sectionOf("probe-batching"),
  probeIcmp: sectionOf("probe-icmp-pings"),
  probeSyntheticBrowser: sectionOf("probe-synthetic-browser"),
  probeReplicaHealth: sectionOf("probe-replica-health"),
  // A global probe's clock, its way out to the internet, and its checks that others pass (#12967, #12957).
  probeClock: sectionOf("probe-clock"),
  probeInternetAccess: sectionOf("probe-internet-access"),
  probeAgreement: sectionOf("probe-agreement"),
  // A global probe that stopped reporting while another still reports (#12953).
  globalProbeDisconnected: sectionOf("a-global-probe-stopped-reporting"),
  sharedVisitorAddress: sectionOf("shared-visitor-address"),
  // Both installs' proxies; each install has its own guide too (below).
  liveUpdates: sectionOf("live-updates"),
  // What the proxy in front lets through, as the address check found it (#12976).
  proxyInFront: sectionOf("the-proxy-in-front-of-oneuptime"),
  tlsCertificate: sectionOf("tls-certificate"),
  customDomainCertificates: sectionOf("custom-domain-certificates"),
  tlsCertificateVerification: sectionOf("tls-certificate-verification"),
  // A file of your own certificate authorities, and one that expires (#12974).
  ownCertificateAuthority: sectionOf("your-own-certificate-authority"),
  environmentConfiguration: sectionOf("environment-configuration"),
  // Master admins a password alone signs in (#12782).
  masterAdminTwoFactor: sectionOf(
    "two-factor-authentication-for-master-admins",
  ),
  enterpriseLicense: sectionOf("enterprise-license"),
  messagingChannel: sectionOf("messaging-channel"),
  customChannel: sectionOf("custom-channel"),
  // No master admin would be told that email stopped (#12787).
  outageNotificationsReachNobody: sectionOf(
    "outage-notifications-reach-nobody",
  ),
  // On-call pages that failed to deliver, and policy runs that never started (#12948).
  onCallPagesFailing: sectionOf("on-call-pages-failing"),
  onCallPolicyRunsNotStarted: sectionOf("on-call-policies-that-do-not-start"),
  // The server's email bounce and spam complaint rates (#12950).
  emailBouncesAndSpamComplaints: sectionOf("email-bounces-and-spam-complaints"),
  // The Slack and Microsoft Teams apps; each app's own guide is the one each finding links (#12944).
  workspaceApps: sectionOf("slack-and-microsoft-teams"),
  // What the scheduled doctor saw from the host or the cluster, and when its reports stop (#12820).
  seenFromTheHostOrTheCluster: sectionOf("seen-from-the-host-or-the-cluster"),
  scheduledDoctorStopped: sectionOf("no-report-from-the-scheduled-doctor"),
  // The checks OneUptime could not run: clocks, refusals, the key check.
  checksThatCouldNotRun: sectionOf("checks-that-could-not-run"),
};

/*
 * What a proxy in front of OneUptime passes on, live updates' included, on
 * Kubernetes: an ingress controller of your own, where Docker Compose has
 * its reverse proxy (INSTALLATION_HEALTH_GUIDES.proxy).
 */
export const LIVE_UPDATES_GUIDE_ON_KUBERNETES: string =
  "/docs/installation/kubernetes#live-updates-do-not-reach-the-browser";

/*
 * What the Helm chart warns about in your values (#12860), which only a
 * Kubernetes install has: the chart's findings, and the one that says they
 * could not be read.
 */
export const CHART_FINDINGS_GUIDE: string =
  "/docs/installation/kubernetes#what-the-chart-warns-about";

/*
 * Visitor addresses on Docker Compose (#12792): IPv6 for OneUptime's
 * network, and a proxy of your own made the only way in. The shared
 * visitor address's finding and the Health page's card link it.
 */
export const VISITOR_ADDRESSES_GUIDE_ON_DOCKER_COMPOSE: string =
  "/docs/installation/docker-compose#visitor-addresses";

// Rotating ENCRYPTION_SECRET, on Docker Compose and on Kubernetes (#12875).
export const ENCRYPTION_SECRET_ROTATION_GUIDE: string =
  "/docs/self-hosted/secrets#rotate-encryption_secret";
