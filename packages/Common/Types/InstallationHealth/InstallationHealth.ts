import { fillTemplate, translationKey } from "../Translator";
import { getProductTitle } from "../Product/ProductCatalog";
import ProductKey, { PRODUCT_KEYS, isProductKey } from "../Product/ProductKey";
import {
  PRESET_TITLES,
  SWITCHABLE_PRODUCTS,
  ServerProductOffReason,
  ServerProductsPreset,
  isServerProductsPreset,
} from "../Product/ServerProducts";
import {
  ServerProductsAnswer,
  ServerProductsSource,
} from "../Product/ServerProductsAnswer";
import ProbeBehindUtil, {
  ProbeBehindBy,
  ProbeBehindByUnit,
  ProbeBehindWork,
} from "../Probe/ProbeBehind";
import ProbeWorkRefusalsUtil, {
  ProbeWorkRefusal,
  ProbeWorkRefusals,
} from "../Probe/ProbeWorkRefusals";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
} from "../Probe/ProbeDevicePollCapacity";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
  readProbeConfigEnvPrefix,
} from "../Probe/ProbeReplicaDiagnostics";
import { ServerSendingState } from "../ServerSending/ServerSendingStatus";
import QueueWorkersHealthUtil, {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOBS,
  InstallationHealthOwnChecks,
  InstallationHealthQueue,
  InstallationHealthQueueWorkers,
  QueueWorkersVerdict,
} from "./QueueWorkersHealth";
import SelfHeartbeatHealthUtil, {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  InstallationHealthSelfHeartbeat,
  SelfHeartbeatAttempt,
} from "./SelfHeartbeatHealth";
import {
  InstallationHealthChartFinding,
  judgeChartFindings,
} from "./ChartFindings";
import { INSTALLATION_HEALTH_MASTER_ADMINS } from "../ServerSetup/MasterAdminTwoFactor";
import {
  INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
  INSTALLATION_HEALTH_MIGRATIONS,
  InstallationHealthMigrationsAhead,
} from "./DatabaseAheadHealth";
import ServerSetupChecklistUtil, {
  ServerSetupCheckDefinition,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupCheckTier,
  ServerSetupChecklistAnswer,
  ServerSetupStatus,
  SERVER_SETUP_ADMIN_PATHS,
  ServerInstallKind,
} from "../ServerSetup/ServerSetupChecklist";

/*
 * WHAT IS WRONG WITH THIS INSTALLATION, AND THE FIX FOR EACH (#6826).
 *
 * One list of findings, worst first, each with what is wrong, why it matters
 * and the exact fix. The server works it out from what it can see of itself
 * (/api/admin/health/doctor, App/API/AdminHealth.ts):
 *
 *   - PostgreSQL, ClickHouse and Valkey answer;
 *   - the database migrations have all run, and none failed;
 *   - ClickHouse's disks have room;
 *   - the background queues are moving: a server takes jobs from each, its
 *     scheduled jobs are on time, and OneUptime's own checks - master
 *     admins' alerts, the capacity emails - ran lately (#12927,
 *     QueueWorkersHealth);
 *   - the heartbeat someone outside watches, where one is set up, reached
 *     its URL (#12784, SelfHeartbeatHealth);
 *   - the global probes keep up: none is behind, its monitors checked or
 *     its network devices polled later than their interval (#9488, #9499,
 *     Types/Probe/ProbeBehind), with how far behind (#11543) - and, for one
 *     behind on its devices, what to set to keep up (#11880);
 *   - the App replicas hand the probes their work: none answers most probe
 *     requests for it busy (#11323, Types/Probe/ProbeWorkRefusals). While
 *     one does, a probe that is behind is not told to be resized;
 *   - the version, against the latest release;
 *   - the server setup checklist (#6824): email, HTTPS, sign-ups, SMS and
 *     calls, probes, backups, update checks. Its words are reused here, so
 *     the checklist and this list never say a thing two ways.
 *
 * Beside the findings, the answer says which products the server switches
 * off (#7481): facts a terminal prints, not faults.
 *
 * Three readers print the same findings:
 *
 *   - `npm run doctor` (Scripts/Install/Doctor.js), on a Docker Compose
 *     server. It asks the local ingress, in a POST with the cluster key from
 *     config.env, and adds what only the host can see: the containers,
 *     config.env, whether HOST reaches this OneUptime, the certificate and
 *     the disk.
 *   - HelmChart/Public/diagnose.sh, on Kubernetes, from inside the app pod,
 *     in a POST with the cluster key the pod holds.
 *   - The Admin Dashboard's OneUptime Health overview, in every edition, in
 *     a GET as a master admin.
 *
 * The terminals read `sentence` and `fixSentence`, filled in English. The
 * Admin Dashboard translates `words` and `fix` with `values`, and writes
 * two kinds of value its own way: a count's words in the reader's
 * language and plural (`plurals`: "11 hours", #11543), and a time in the
 * reader's zone and on their clock (`times`, #10304). `values` holds each
 * of those in English too - a time in UTC - for the terminals.
 *
 * A finding's level:
 *
 *   - fix:  something required fails. `npm run doctor` exits 1.
 *   - warn: worth a look; OneUptime works without it.
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstallationHealthLevel {
  Fix = "fix",
  Warn = "warn",
}

export enum InstallationHealthFindingId {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
  ValkeyEvictionPolicy = "valkey-eviction-policy",
  ValkeyMemory = "valkey-memory",
  ValkeyEvictions = "valkey-evictions",
  ValkeyRejectedConnections = "valkey-rejected-connections",
  ValkeyPersistenceFailed = "valkey-persistence-failed",
  PostgresConnections = "postgres-connections",
  PostgresBlockedQueries = "postgres-blocked-queries",
  PostgresWraparound = "postgres-wraparound",
  PostgresReadReplica = "postgres-read-replica",
  PostgresStartupParamsStripped = "postgres-startup-params-stripped",
  ClickhouseInsertBackpressure = "clickhouse-insert-backpressure",
  ClickhouseFailedMutations = "clickhouse-failed-mutations",
  ClickhouseTooManyParts = "clickhouse-too-many-parts",
  MigrationFailed = "migration-failed",
  MigrationsPending = "migrations-pending",
  // Migrations a newer OneUptime applied, after a rollback (#12775).
  DatabaseNewerThanApp = "database-newer-than-app",
  ClickhouseDisk = "clickhouse-disk",
  QueueBacklog = "queue-backlog",
  /*
   * Queues no server takes jobs from (#12927): one finding naming them,
   * something to fix when paging or notifications stop.
   */
  NoQueueWorkers = "no-queue-workers",
  // Scheduled jobs overdue in a queue a server may still be connected to (#12927).
  ScheduledJobsOverdue = "scheduled-jobs-overdue",
  // OneUptime's own checks - master admins' alerts, capacity emails - have not run lately (#12927).
  OwnChecksNotRunning = "own-checks-not-running",
  // The heartbeat URL did not take the last heartbeat (#12784).
  SelfHeartbeatNotTaken = "self-heartbeat-not-taken",
  /*
   * A global probe that is behind: its finding's id is this and the
   * probe's id ("global-probe-behind-<id>"), one finding a probe.
   */
  GlobalProbeBehind = "global-probe-behind",
  /*
   * A global probe that is behind on the network devices it polls (#9499):
   * "global-probe-devices-behind-<id>", beside its monitors' finding.
   */
  GlobalProbeDevicesBehind = "global-probe-devices-behind",
  /*
   * App replicas that answer most of the probes' requests for work busy
   * (#11323): one finding, naming them.
   */
  ProbeWorkRefused = "probe-work-refused",
  ProbeInvertedBatching = "probe-inverted-batching",
  ProbeIcmpUnavailable = "probe-icmp-unavailable",
  ProbePlaywrightUnavailable = "probe-playwright-unavailable",
  ProbeReplicaDegraded = "probe-replica-degraded",
  SharedVisitorAddresses = "shared-visitor-addresses",
  InsecureTlsBypass = "insecure-tls-bypass",
  ShippedEncryptionSecret = "shipped-encryption-secret",
  /*
   * What the app says once at boot (#12774): REGISTER_PROBE_KEY or
   * ONEUPTIME_SECRET unset or a value the repository ships, datastore
   * passwords that still hold one, and incoming email on without a webhook
   * secret OneUptime may use.
   */
  ShippedProbeKey = "shipped-probe-key",
  ShippedClusterKey = "shipped-cluster-key",
  ShippedDatastorePassword = "shipped-datastore-password",
  /*
   * Master admins a password alone signs in (#12782), by email: the setup
   * checklist's MasterAdminTwoFactor check, said with their names.
   */
  MasterAdminWithoutTwoFactor = "master-admin-without-2fa",
  InboundEmailSecretMissing = "inbound-email-secret-missing",
  /*
   * TELEMETRY_WAIT_FOR_ASYNC_INSERT off, as config.env files made before
   * 18.1.0 had it (#12836): writes acknowledged before ClickHouse stores
   * them. Scripts/Install/ChangedDefaults.js names this id.
   */
  TelemetryFireAndForget = "telemetry-fire-and-forget",
  /*
   * ENCRYPTION_SECRET is not the key the database was encrypted with
   * (#12874): its key check, or a sample of its values, does not decrypt.
   */
  EncryptionSecretMismatch = "encryption-secret-mismatch",
  // The key check could not be read: said, never taken for a match.
  EncryptionSecretUnchecked = "encryption-secret-unchecked",
  InvalidEnvironmentConfig = "invalid-environment-config",
  /*
   * What the Helm chart found wrong with its values as it rendered (#12860,
   * ChartFindings): each is "chart-configuration-" and the chart's id, in
   * the chart's words. This id alone: the chart wrote them, and they could
   * not be read.
   */
  ChartConfiguration = "chart-configuration",
  TlsCertificateExpiry = "tls-certificate-expiry",
  EnterpriseLicenseExpiring = "enterprise-license-expiring",
  ExtendedSendingChannelFailing = "extended-sending-channel-failing",
  UpdateAvailable = "update-available",
}

// What was looked at, so a reader can say what an empty list covers.
export enum InstallationHealthCheck {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
  ValkeyHealth = "valkey-health",
  PostgresHealth = "postgres-health",
  ClickhouseHealth = "clickhouse-health",
  Migrations = "migrations",
  ClickhouseDisk = "clickhouse-disk",
  Queues = "queues",
  /*
   * Whether a server takes jobs from every queue and its scheduled jobs are
   * on time (#12927): listed only when both were read for every queue, as
   * they are not where Valkey refuses CLIENT LIST.
   */
  QueueWorkers = "queue-workers",
  // Whether OneUptime's own checks ran lately (#12927): listed only when read.
  OwnChecks = "own-checks",
  GlobalProbes = "global-probes",
  ProbeFleet = "probe-fleet",
  RuntimeConfig = "runtime-config",
  TlsCertificates = "tls-certificates",
  EnterpriseLicense = "enterprise-license",
  ExtendedSendingChannels = "extended-sending-channels",
  Version = "version",
  ServerSetup = "server-setup",
}

// The Admin Dashboard pages the findings are fixed on.
export const INSTALLATION_HEALTH_ADMIN_PATHS: {
  postgres: string;
  redis: string;
  clickhouse: string;
  queues: string;
  migrations: string;
  probes: string;
  host: string;
  license: string;
  whatsapp: string;
  telegram: string;
  setup: string;
} = {
  postgres: "/admin/health/postgres",
  redis: "/admin/health/redis",
  clickhouse: "/admin/health/clickhouse",
  queues: "/admin/health/queues",
  migrations: "/admin/health/migrations",
  probes: "/admin/health/probes",
  host: "/admin/settings/host",
  license: "/admin/settings/license",
  whatsapp: "/admin/settings/whatsapp",
  telegram: "/admin/settings/telegram",
  setup: SERVER_SETUP_ADMIN_PATHS.setup,
};

export const INSTALLATION_HEALTH_GUIDES: {
  probeBehind: string;
  upgrading: string;
  changedDefaults: string;
  queueWorkers: string;
  selfHeartbeat: string;
  selfHeartbeatOnKubernetes: string;
  encryptionSecretMismatch: string;
  registerProbeKey: string;
  oneuptimeSecret: string;
  datastorePasswords: string;
  inboundEmailSecret: string;
} = {
  probeBehind: "/docs/probe/custom-probe#a-probe-is-behind",
  upgrading: "/docs/installation/upgrading",
  changedDefaults:
    "/docs/installation/upgrading#settings-whose-default-changed",
  // Who works the queues on each install, and what to do when none does (#12927).
  queueWorkers:
    "/docs/self-hosted/architecture#when-no-server-works-the-queues",
  // Watching OneUptime from outside, and its heartbeat (#12784), on Docker Compose and on Kubernetes.
  selfHeartbeat:
    "/docs/installation/docker-compose#watch-oneuptime-from-outside",
  selfHeartbeatOnKubernetes:
    "/docs/installation/kubernetes#watch-oneuptime-from-outside",
  encryptionSecretMismatch:
    "/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database",
  // The other secrets, each with how it is changed and what that costs (#12774).
  registerProbeKey: "/docs/self-hosted/secrets#register_probe_key",
  oneuptimeSecret: "/docs/self-hosted/secrets#oneuptime_secret",
  datastorePasswords: "/docs/self-hosted/secrets#datastore-passwords",
  inboundEmailSecret:
    "/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime",
};

/*
 * ClickHouse's disk: below this share free it is something to fix, below
 * the other worth a look. ClickHouse stops taking writes when a disk fills,
 * and merges need room of their own.
 */
export const CLICKHOUSE_DISK_FIX_FREE_PERCENT: number = 10;
export const CLICKHOUSE_DISK_WARN_FREE_PERCENT: number = 20;

/*
 * A queue with more jobs than this waiting is behind. BullMQ keeps the last
 * 100 failed jobs of every queue, so a count of failed jobs says nothing
 * about now; a backlog that grows does.
 */
export const QUEUE_BACKLOG_LIMIT: number = 1000;

/*
 * Day 2 Operations root-cause thresholds (#12025).
 */
export const VALKEY_MEMORY_WARN_PERCENT: number = 80;
export const VALKEY_MEMORY_FIX_PERCENT: number = 90;
export const VALKEY_REJECTED_CONNECTIONS_FIX_COUNT: number = 100;

export const POSTGRES_CONNECTIONS_WARN_PERCENT: number = 75;
export const POSTGRES_CONNECTIONS_FIX_PERCENT: number = 90;
export const POSTGRES_BLOCKED_QUERIES_FIX_COUNT: number = 5;
export const POSTGRES_XID_WRAPAROUND_LIMIT: number = 2_000_000_000;
export const POSTGRES_WRAPAROUND_WARN_PERCENT: number = 50;
export const POSTGRES_WRAPAROUND_FIX_PERCENT: number = 75;

export const CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT: number = 5;
export const CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT: number = 150;
export const CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT: number = 250;

export const TLS_CERT_REPEATED_FAILURE_FIX_COUNT: number = 3;
export const ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS: number = 14;

// What each finding says: the title, what is wrong and why, and the fix.
export const INSTALLATION_HEALTH_WORDS: Readonly<
  Record<
    InstallationHealthFindingId,
    { title: string; words: string; fix: string }
  >
> = {
  [InstallationHealthFindingId.Postgres]: {
    title: translationKey("PostgreSQL"),
    words: translationKey(
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    ),
    fix: translationKey(
      "Check that PostgreSQL is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.Clickhouse]: {
    title: translationKey("ClickHouse"),
    words: translationKey(
      "ClickHouse does not answer, so logs, metrics, traces and monitor results are not saved.",
    ),
    fix: translationKey(
      "Check that ClickHouse is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.Valkey]: {
    title: translationKey("Valkey"),
    words: translationKey(
      "Valkey does not answer, so background jobs and live updates stop.",
    ),
    fix: translationKey(
      "Check that Valkey is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.QueueValkey]: {
    title: translationKey("Queue Valkey"),
    words: translationKey(
      "Queue Valkey does not answer, so background jobs, telemetry ingestion and probe updates stop.",
    ),
    fix: translationKey(
      "Check that the Valkey configured by VALKEY_QUEUE_HOST is running and reachable, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.ValkeyEvictionPolicy]: {
    title: translationKey("Valkey eviction policy"),
    words: translationKey(
      "{{instance}} uses maxmemory-policy {{policy}} instead of noeviction, so it silently evicts BullMQ job state and cron locks.",
    ),
    fix: translationKey(
      "Set maxmemory-policy noeviction in your Valkey configuration so background jobs and locks are never evicted.",
    ),
  },
  [InstallationHealthFindingId.ValkeyMemory]: {
    title: translationKey("Valkey memory"),
    words: translationKey(
      "{{instance}} is using {{percent}}% of its memory limit ({{used}} of {{max}}). When memory fills, writes fail and jobs stop.",
    ),
    fix: translationKey(
      "Raise Valkey maxmemory, or isolate background queues onto a dedicated VALKEY_QUEUE_HOST instance.",
    ),
  },
  [InstallationHealthFindingId.ValkeyEvictions]: {
    title: translationKey("Valkey key evictions"),
    words: translationKey(
      "{{instance}} has evicted {{count}} keys, dropping BullMQ jobs, rate-limit counters or distributed locks.",
    ),
    fix: translationKey(
      "Set maxmemory-policy noeviction and raise Valkey maxmemory so keys are never evicted.",
    ),
  },
  [InstallationHealthFindingId.ValkeyRejectedConnections]: {
    title: translationKey("Valkey rejected connections"),
    words: translationKey(
      "{{instance}} rejected {{count}} client connections because it reached its client limit.",
    ),
    fix: translationKey(
      "Raise maxclients in your Valkey configuration, or reduce app and worker replica fan-out.",
    ),
  },
  [InstallationHealthFindingId.ValkeyPersistenceFailed]: {
    title: translationKey("Valkey persistence"),
    words: translationKey(
      "{{instance}} failed to save to disk, which can trigger MISCONF errors and block all writes.",
    ),
    fix: translationKey(
      "Check disk space, permissions and memory overcommit on the Valkey host, and read its log for the save error.",
    ),
  },
  [InstallationHealthFindingId.PostgresConnections]: {
    title: translationKey("PostgreSQL connections"),
    words: translationKey(
      "PostgreSQL is using {{active}} of {{max}} connections ({{percent}}%), risking connection refusal under load.",
    ),
    fix: translationKey(
      "Enable PgBouncer (pgbouncer.enabled: true in Helm or --profile pgbouncer in Compose), or raise max_connections and lower DATABASE_MAX_OPEN_CONNECTIONS.",
    ),
  },
  [InstallationHealthFindingId.PostgresBlockedQueries]: {
    title: translationKey("PostgreSQL lock waits"),
    words: translationKey(
      "PostgreSQL queries blocked waiting on locks: {{count}}. Lock waits can stall requests and background jobs.",
    ),
    fix: translationKey(
      "Open PostgreSQL activity on the PostgreSQL page of OneUptime Health to identify and end the blocking query.",
    ),
  },
  [InstallationHealthFindingId.PostgresWraparound]: {
    title: translationKey("PostgreSQL transaction ID age"),
    words: translationKey(
      "PostgreSQL transaction ID age is at {{percent}}% of the wraparound limit, where PostgreSQL halts all writes.",
    ),
    fix: translationKey(
      "Verify autovacuum is enabled and keeping up, and run VACUUM FREEZE on the oldest tables.",
    ),
  },
  [InstallationHealthFindingId.PostgresReadReplica]: {
    title: translationKey("PostgreSQL read replica"),
    words: translationKey(
      "The PostgreSQL read replica is unreachable, so read traffic is falling back to the primary database.",
    ),
    fix: translationKey(
      "Check DATABASE_READ_REPLICA_HOST, network reachability and the replica's logs.",
    ),
  },
  [InstallationHealthFindingId.PostgresStartupParamsStripped]: {
    title: translationKey("PostgreSQL session settings"),
    words: translationKey(
      "An external connection pooler stripped PostgreSQL startup settings such as lock_timeout or jit=off, leaving queries without safety timeouts.",
    ),
    fix: translationKey(
      "Set lock_timeout and jit = off via ALTER ROLE or ALTER DATABASE, or add options to PgBouncer ignore_startup_parameters.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseInsertBackpressure]: {
    title: translationKey("ClickHouse insert backpressure"),
    words: translationKey(
      "ClickHouse is refusing telemetry inserts, so ingestion workers are paused under backpressure.",
    ),
    fix: translationKey(
      "Check ClickHouse disk space, active merges and insert concurrency on the ClickHouse page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseFailedMutations]: {
    title: translationKey("ClickHouse mutations"),
    words: translationKey(
      "ClickHouse has failed mutations in system.mutations ({{count}}), which can block background merges and retention deletes.",
    ),
    fix: translationKey(
      "Inspect system.mutations on the ClickHouse page of OneUptime Health and resolve or kill stuck mutations.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseTooManyParts]: {
    title: translationKey("ClickHouse active parts"),
    words: translationKey(
      "ClickHouse partition {{partition}} in {{table}} has {{parts}} active parts. ClickHouse rejects inserts at 300 parts.",
    ),
    fix: translationKey(
      "Enable telemetry batching or fan-in writes, or give ClickHouse more CPU and disk I/O for merges.",
    ),
  },
  [InstallationHealthFindingId.MigrationFailed]: {
    title: translationKey("Database migrations"),
    words: translationKey(
      "The database migration {{name}} failed on {{time}}: {{reason}}",
    ),
    fix: translationKey(
      "Fix what the error names, then restart OneUptime so the migration runs again.",
    ),
  },
  [InstallationHealthFindingId.MigrationsPending]: {
    title: translationKey("Database migrations"),
    words: translationKey(
      "Database migrations are still running: {{count}} left. They run while OneUptime starts.",
    ),
    fix: translationKey(
      "Wait a few minutes. If they do not finish, restart OneUptime and read the app's log.",
    ),
  },
  [InstallationHealthFindingId.DatabaseNewerThanApp]: {
    title: translationKey("Database migrations"),
    words: translationKey(
      "The database was migrated by a newer version of OneUptime than this one: it has {{migrations}} this version does not know.",
    ),
    fix: translationKey(
      "If you rolled back on purpose and the release notes say that rollback is safe, or an upgrade is replacing this server, nothing needs doing. Otherwise run the newer version again (APP_TAG in config.env and npm run update, or image.tag in your Helm values and helm upgrade), or restore the backup taken before the upgrade: this version may fail where the newer one changed the database.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseDisk]: {
    title: translationKey("ClickHouse disk"),
    words: translationKey(
      "ClickHouse's disk {{disk}} has {{free}} free of {{total}}. When it fills, ClickHouse stops saving telemetry.",
    ),
    fix: translationKey(
      "Give the disk more space, or turn on automatic pruning on the ClickHouse page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.QueueBacklog]: {
    title: translationKey("Background jobs"),
    words: translationKey(
      "{{count}} jobs are waiting in the {{queue}} queue, so the workers are behind.",
    ),
    fix: translationKey(
      "Give the workers more memory and CPU, and read the app's log for jobs that keep failing.",
    ),
  },
  /*
   * Queues no server works (#12927). The finding's words name what stops
   * with them, and its fix is the install's (QueueWorkersHealth): these are
   * the words for queues that carry neither paging nor notifications, and
   * the fix while the server cannot tell how it was installed.
   */
  [InstallationHealthFindingId.NoQueueWorkers]: {
    title: translationKey("Queue workers"),
    words: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.other,
    fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
  },
  [InstallationHealthFindingId.ScheduledJobsOverdue]: {
    title: translationKey("Scheduled jobs"),
    words: translationKey(
      "The {{queue}} queue has {{jobs}} due more than five minutes ago, so no server is taking its jobs.",
    ),
    fix: translationKey(
      'Restart the servers that work the queues, the app or the worker containers or pods, and read their log for "Queue worker error".',
    ),
  },
  /*
   * OneUptime's own checks that have not run lately (#12927): master
   * admins' alerts, and the capacity emails. Only the capacity check late
   * is worded on its own (INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS).
   */
  [InstallationHealthFindingId.OwnChecksNotRunning]: {
    title: translationKey("OneUptime's own checks"),
    words: translationKey(
      "OneUptime's own background checks have not run since {{time}}, so no alert or capacity email can be sent.",
    ),
    fix: translationKey(
      'They run as background jobs. Fix the queue workers first when they are listed here; otherwise restart the servers that work the queues, and read their log for "Queue job failed".',
    ),
  },
  /*
   * The heartbeat URL did not take the last heartbeat (#12784): these are
   * the words when it did not answer; when it answered with a status that
   * is not 2xx, INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS.
   */
  [InstallationHealthFindingId.SelfHeartbeatNotTaken]: {
    title: translationKey("Heartbeat"),
    words: translationKey(
      "The heartbeat URL did not answer at {{time}}, so whoever watches this server from outside does not hear from it.",
    ),
    fix: translationKey(
      "Check that SELF_HEARTBEAT_URL in config.env, or selfMonitoring.heartbeatUrl in the Helm chart's values, is your Incoming Request monitor's URL, and that this server can reach it.",
    ),
  },
  /*
   * A global probe's fixes when OneUptime cannot tell whose settings in
   * config.env it is set by (#11880): the Helm chart's probes, a probe run
   * by hand. Docker Compose runs two, each set by its own, so the fix names
   * both, each with the GLOBAL_PROBE_n_NAME it goes with, rather than
   * probe-1's for either. One that says whose it is gets its own
   * (INSTALLATION_HEALTH_COMPOSE_PROBE_FIX).
   */
  [InstallationHealthFindingId.GlobalProbeBehind]: {
    title: translationKey("Global probes"),
    words: translationKey(
      "{{probe}} is behind: since {{time}}, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
    ),
    fix: translationKey(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise its monitoringWorkers in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_MONITORING_WORKERS in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_MONITORING_WORKERS if GLOBAL_PROBE_2_NAME is.",
    ),
  },
  [InstallationHealthFindingId.GlobalProbeDevicesBehind]: {
    title: translationKey("Global probes"),
    words: translationKey(
      "{{probe}} is behind on its network devices: since {{time}}, they have waited more than a minute past their poll time, so they are polled less often than set.",
    ),
    fix: translationKey(
      "Let the probe poll more devices at once, and give it the CPU to match: raise its networkDevicePollConcurrency in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    ),
  },
  [InstallationHealthFindingId.ProbeWorkRefused]: {
    title: translationKey("Probe scheduling"),
    words: translationKey(
      "Since {{time}}, most of the probes' requests for work have been answered busy by {{replicas}}, which refused {{probes}} their work: their monitors are checked late, or not at all.",
    ),
    fix: translationKey(
      "Restart the App replicas it names, and look in their log for the Probe alarm lines. If they are only short of slots, raise PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS: /metrics/probe-scheduling shows how each replica hands out probe work.",
    ),
  },
  [InstallationHealthFindingId.ProbeInvertedBatching]: {
    title: translationKey("Probe batching"),
    words: translationKey(
      "Probe {{probe}} runs {{workers}} monitoring workers with a fetch limit of {{fetchLimit}}, multiplying monitor claim load on PostgreSQL.",
    ),
    fix: translationKey(
      "Raise PROBE_MONITOR_FETCH_LIMIT (for example 50) and lower PROBE_MONITORING_WORKERS to keep throughput with fewer database queries.",
    ),
  },
  [InstallationHealthFindingId.ProbeIcmpUnavailable]: {
    title: translationKey("Probe ICMP pings"),
    words: translationKey(
      "Probe {{probe}} cannot send native ICMP pings: {{reason}}",
    ),
    fix: translationKey(
      "Grant CAP_NET_RAW or set net.ipv4.ping_group_range on the probe container so ping monitors use native ICMP.",
    ),
  },
  [InstallationHealthFindingId.ProbePlaywrightUnavailable]: {
    title: translationKey("Probe synthetic browser"),
    words: translationKey(
      "Probe {{probe}} cannot reliably run synthetic browser checks: {{reason}}",
    ),
    fix: translationKey(
      "Verify Chromium is installed under PLAYWRIGHT_BROWSERS_PATH and ensure /dev/shm is at least 512 MiB.",
    ),
  },
  [InstallationHealthFindingId.ProbeReplicaDegraded]: {
    title: translationKey("Probe replica health"),
    words: translationKey(
      "Probe {{probe}} has degraded replicas experiencing batcher drops, saturated check queues or event-loop stalls.",
    ),
    fix: translationKey(
      "Inspect the probe's CPU, memory and concurrency settings on the Probes page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.SharedVisitorAddresses]: {
    title: translationKey("Shared visitor address"),
    words: translationKey(
      "Multiple users are signing in from the same private proxy address ({{ip}}), which breaks per-client rate limits and IP allowlists.",
    ),
    fix: translationKey(
      "Set TRUSTED_PROXY_HOPS to match your proxy chain and preserve client IPs on ingress (externalTrafficPolicy: Local on Kubernetes).",
    ),
  },
  [InstallationHealthFindingId.InsecureTlsBypass]: {
    title: translationKey("TLS certificate verification"),
    words: translationKey(
      "NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS certificate verification for all outbound HTTPS connections.",
    ),
    fix: translationKey(
      "Remove NODE_TLS_REJECT_UNAUTHORIZED=0 and configure your custom CA certificate via NODE_EXTRA_CA_CERTS instead.",
    ),
  },
  [InstallationHealthFindingId.ShippedEncryptionSecret]: {
    title: translationKey("Encryption secret"),
    words: translationKey(
      "ENCRYPTION_SECRET is still unset or set to a placeholder shipped in the repository, so encrypted credentials use a public key.",
    ),
    fix: translationKey(
      "On an install that already stores credentials, rotate it with npm run rotate-encryption-secret (Docker Compose) or the rotation Job (Kubernetes): changing the value alone makes stored credentials unreadable.",
    ),
  },
  [InstallationHealthFindingId.ShippedProbeKey]: {
    title: translationKey("Global probe registration"),
    words: translationKey(
      "REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it and no probe can register as a global probe.",
    ),
    fix: translationKey(
      "Set REGISTER_PROBE_KEY to a long random value (openssl rand -hex 32 makes one): in config.env and run npm start (Docker Compose), or as registerProbeKey in your Helm values and run helm upgrade (Kubernetes). Give every global probe you run elsewhere the same value.",
    ),
  },
  [InstallationHealthFindingId.ShippedClusterKey]: {
    title: translationKey("Cluster key"),
    words: translationKey(
      "ONEUPTIME_SECRET is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it from every caller: a script or integration that calls OneUptime with it fails.",
    ),
    fix: translationKey(
      "Set ONEUPTIME_SECRET to a long random value (openssl rand -hex 32 makes one): in config.env and run npm start (Docker Compose), or as oneuptimeSecret in your Helm values and run helm upgrade (Kubernetes).",
    ),
  },
  [InstallationHealthFindingId.ShippedDatastorePassword]: {
    title: translationKey("Datastore passwords"),
    words: translationKey(
      "These datastore passwords still hold a value shipped in the OneUptime repository, which is public: {{settings}}.",
    ),
    fix: translationKey(
      "With Docker Compose, npm start gives the ClickHouse and Valkey it runs a random password; change PostgreSQL's in PostgreSQL first, then set the same value in config.env and run npm start. On Kubernetes, and for a datastore OneUptime does not run, change the password on the datastore first, then in your Helm values or config.env.",
    ),
  },
  [InstallationHealthFindingId.MasterAdminWithoutTwoFactor]: {
    title: translationKey("Two-factor authentication"),
    words: translationKey(
      "A password alone signs in {{admins}}: {{emails}}. A master admin can change every setting of this server and manage every project and user, so a stolen password would be enough to take it over.",
    ),
    fix: translationKey(
      "Each of them turns on two-factor authentication on their own profile in the Dashboard, under Two-factor authentication. Master admins whose accounts single sign-on made, with a password OneUptime generated, are left out: their identity provider asks for the second factor.",
    ),
  },
  [InstallationHealthFindingId.InboundEmailSecretMissing]: {
    title: translationKey("Incoming email"),
    words: translationKey(
      "INBOUND_EMAIL_DOMAIN is set, but INBOUND_EMAIL_WEBHOOK_SECRET is unset, blank or a placeholder, so OneUptime refuses every email delivered to the inbound domain: none reaches an Incoming Email monitor or a workflow.",
    ),
    fix: translationKey(
      "Set INBOUND_EMAIL_WEBHOOK_SECRET to the long random value the Destination URL in SendGrid's Inbound Parse settings ends with, changing that URL first if it does not end with one of your own: in config.env and run npm start (Docker Compose), or as inboundEmail.webhookSecret in your Helm values and run helm upgrade (Kubernetes).",
    ),
  },
  [InstallationHealthFindingId.EncryptionSecretMismatch]: {
    title: translationKey("Encryption secret"),
    words: translationKey(
      "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
    ),
    fix: translationKey(
      "Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).",
    ),
  },
  [InstallationHealthFindingId.EncryptionSecretUnchecked]: {
    title: translationKey("Encryption secret"),
    words: translationKey(
      "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with.",
    ),
    fix: translationKey(
      "Make sure PostgreSQL answers and every migration has run, then open this page again.",
    ),
  },
  [InstallationHealthFindingId.TelemetryFireAndForget]: {
    title: translationKey("Telemetry writes"),
    words: translationKey(
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost.",
    ),
    fix: translationKey(
      "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env and run npm start, or set telemetryWaitForAsyncInsert to true in your Helm values, so each write is acknowledged once ClickHouse has stored it.",
    ),
  },
  [InstallationHealthFindingId.InvalidEnvironmentConfig]: {
    title: translationKey("Environment configuration"),
    words: translationKey(
      "Invalid environment variable values fell back to defaults: {{vars}}.",
    ),
    fix: translationKey(
      "Fix them in config.env and run npm start (Docker Compose), or in your Helm values and run helm upgrade (Kubernetes).",
    ),
  },
  /*
   * The title of every finding the chart wrote, whose words and fix are
   * the chart's own; the words and fix here say they could not be read.
   */
  [InstallationHealthFindingId.ChartConfiguration]: {
    title: translationKey("Helm chart"),
    words: translationKey(
      "OneUptime could not read what the Helm chart found wrong with your values (the ConfigMap <release>-chart-findings, mounted into the app pod), so the warnings helm install and helm upgrade print are not on this page.",
    ),
    fix: translationKey(
      "Run helm upgrade, or sync the application in Argo CD, so the chart writes them again, then check again. Until then, kubectl get configmap <release>-chart-findings -o yaml shows them.",
    ),
  },
  [InstallationHealthFindingId.TlsCertificateExpiry]: {
    title: translationKey("TLS certificate"),
    words: translationKey(
      "The TLS certificate for {{domain}} has expired, so browsers will reject HTTPS connections.",
    ),
    fix: translationKey(
      "Check DNS records, port 80 and 443 reachability, and the Nginx logs to restore ACME certificate renewal.",
    ),
  },
  [InstallationHealthFindingId.EnterpriseLicenseExpiring]: {
    title: translationKey("Enterprise license"),
    words: translationKey(
      "The OneUptime Enterprise license has expired or is invalid, so Enterprise features are restricted.",
    ),
    fix: translationKey(
      "Renew or update your license under Settings > License in the Admin Dashboard.",
    ),
  },
  [InstallationHealthFindingId.ExtendedSendingChannelFailing]: {
    title: translationKey("Messaging channel"),
    words: translationKey("{{channel}} notifications are failing: {{error}}"),
    fix: translationKey(
      "Verify the {{channel}} credentials and configuration in the Admin Dashboard under Settings.",
    ),
  },
  [InstallationHealthFindingId.UpdateAvailable]: {
    title: translationKey("Version"),
    words: translationKey(
      "This server runs OneUptime {{current}}. {{latest}} is out.",
    ),
    fix: translationKey(
      "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
    ),
  },
};

// The fix of a step of the server setup checklist: its own page.
export const INSTALLATION_HEALTH_SETUP_FIX: string = translationKey(
  "Finish it on the Server Setup page.",
);

/*
 * A global probe's findings once how far behind it is, is known (#11543):
 * on 27 November 2026 a global probe handed nothing for twelve hours read
 * the same as one a minute late. {{behindBy}} is one of
 * INSTALLATION_HEALTH_BEHIND_BY, in the reader's plural.
 */
export const INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS: Readonly<
  Record<ProbeBehindWork, string>
> = {
  [ProbeBehindWork.MonitorChecks]: translationKey(
    "{{probe}} is behind by {{behindBy}}: since {{time}}, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
  ),
  [ProbeBehindWork.DevicePolls]: translationKey(
    "{{probe}} is behind on its network devices by {{behindBy}}: since {{time}}, they have waited more than a minute past their poll time, so they are polled less often than set.",
  ),
};

// How far behind, in the unit ProbeBehindUtil.getBehindByAmount picks.
export const INSTALLATION_HEALTH_BEHIND_BY: Readonly<
  Record<ProbeBehindByUnit, InstallationHealthPluralWords>
> = {
  minute: {
    one: translationKey("{{count}} minute"),
    other: translationKey("{{count}} minutes"),
  },
  hour: {
    one: translationKey("{{count}} hour"),
    other: translationKey("{{count}} hours"),
  },
  day: {
    one: translationKey("{{count}} day"),
    other: translationKey("{{count}} days"),
  },
};

// How many probes the App replicas refused work.
export const INSTALLATION_HEALTH_PROBES: InstallationHealthPluralWords = {
  one: translationKey("{{count}} probe"),
  other: translationKey("{{count}} probes"),
};

/*
 * A behind global probe's fix while App replicas refuse the probes their
 * work: nothing on the probe would help (#11322).
 */
export const INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX: string =
  translationKey(
    "Nothing on the probe needs to change: the App replicas are not handing it its work (see Probe scheduling above), and it catches up once they do.",
  );

// How many devices a global probe polls a minute, or needs to: "about 190 devices".
export const INSTALLATION_HEALTH_ABOUT_DEVICES: InstallationHealthPluralWords =
  {
    one: translationKey("about {{count}} device"),
    other: translationKey("about {{count}} devices"),
  };

/*
 * A global probe behind on its network devices, when OneUptime can tell
 * what it needs to keep up (#11880): its fix says how many devices it polls
 * a minute against how many it needs to, and what to set - on its one copy,
 * or on the replicas the Helm chart runs (probes.<name>.replicaCount) -
 * rather than to raise the setting, never by how much. Or that it is
 * catching up, and nothing needs to change. On its one copy, when OneUptime
 * cannot tell whose settings in config.env it is set by, the fix names the
 * Helm value and both Docker Compose probes' settings, each with the
 * GLOBAL_PROBE_n_NAME it goes with; one that says whose it is gets its own
 * (INSTALLATION_HEALTH_COMPOSE_PROBE_FIX). More copies than one are the
 * Helm chart's to run: Docker Compose runs each of its probes as one
 * container on the host's network and one port.
 */
export const INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX: Readonly<{
  oneCopy: string;
  copies: string;
  catchingUp: string;
}> = {
  oneCopy: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set the probe's networkDevicePollConcurrency in the Helm values to {{value}}, and give it the CPU to match. On Docker Compose, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to {{value}} if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
  ),
  copies: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set the probe's replicaCount to {{copies}} and its networkDevicePollConcurrency to {{value}} in the Helm values, and give it the CPU to match.",
  ),
  catchingUp: translationKey(
    "It polls {{polls}} a minute and needs to poll only {{due}} a minute to poll each as often as set, so it is catching up: nothing on it needs to change.",
  ),
};

/*
 * The fixes of a global probe that Docker Compose runs and that says whose
 * settings in config.env it is set by (configEnvPrefix, #11880): its own,
 * {{setting}} - GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY for probe-2 -
 * never another probe's. Behind on its monitors, on its network devices,
 * and on them with what to set on its one copy.
 */
export const INSTALLATION_HEALTH_COMPOSE_PROBE_FIX: Readonly<{
  monitorChecks: string;
  devicePolls: string;
  devicePollsOneCopy: string;
}> = {
  monitorChecks: translationKey(
    "Give the probe more CPU and memory, or let it check more monitors at once: raise {{setting}} in config.env.",
  ),
  devicePolls: translationKey(
    "Let the probe poll more devices at once, and give it the CPU to match: raise {{setting}} in config.env.",
  ),
  devicePollsOneCopy: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{setting}} in config.env to {{value}}, and give it the CPU to match.",
  ),
};

// Each kind of work's setting, after a Docker Compose probe's prefix.
const COMPOSE_PROBE_SETTING_SUFFIXES: Record<ProbeBehindWork, string> = {
  [ProbeBehindWork.MonitorChecks]: "_MONITORING_WORKERS",
  [ProbeBehindWork.DevicePolls]: "_NETWORK_DEVICE_POLL_CONCURRENCY",
};

// A behind global probe's fix that says what to set, and what fills it in.
export interface InstallationHealthDevicePollFix {
  fix: string;
  values: Record<string, string>;
  plurals: Record<string, InstallationHealthPlural>;
}

// What the Admin Dashboard says when there is nothing to list.
export const INSTALLATION_HEALTH_ALL_RIGHT: string = translationKey(
  "Everything looks right.",
);

// Variant wording when a configured read replica is reachable now but recorded fallbacks.
export const INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS: string =
  translationKey(
    "The PostgreSQL read replica fell back to the primary database ({{count}} fallbacks recorded), which increases load on the primary.",
  );

// Variant wording for TLS certificates that have repeated ACME renewal failures.
export const INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS: string =
  translationKey(
    "Automatic TLS certificate renewal for {{domain}} has failed repeatedly, risking HTTPS expiration.",
  );

// Variant wording for TLS certificates expiring soon ({{expiresIn}} uses the day plural).
export const INSTALLATION_HEALTH_TLS_EXPIRING_WORDS: string = translationKey(
  "The TLS certificate for {{domain}} expires in {{expiresIn}}.",
);

// Variant wording for an Enterprise license currently in its grace period.
export const INSTALLATION_HEALTH_LICENSE_GRACE_WORDS: string = translationKey(
  "The OneUptime Enterprise license is in its grace period and expires in {{expiresIn}}.",
);

// Variant wording for an Enterprise license expiring within the warning window.
export const INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS: string =
  translationKey("The OneUptime Enterprise license expires in {{expiresIn}}.");

/*
 * A count's two English sentences, as a PluralTemplate holds them: `other`
 * is the translation key, and `one` is read for the counts a language calls
 * one. {{count}} is the count.
 */
export interface InstallationHealthPluralWords {
  one: string;
  other: string;
}

// A count in a finding's words: "11 hours", "57 probes".
export interface InstallationHealthPlural
  extends InstallationHealthPluralWords {
  count: number;
}

// One finding.
export interface InstallationHealthFinding {
  // An InstallationHealthFindingId, or "setup-" and the checklist's id.
  id: string;
  level: InstallationHealthLevel;
  // English, and the key the Admin Dashboard translates it by.
  title: string;
  // What is wrong and why, in English with {{placeholders}}.
  words: string;
  // The fix, in English with the same placeholders; null when a page is the fix.
  fix: string | null;
  values: Record<string, string>;
  /*
   * Values the Admin Dashboard writes its reader's way, by placeholder: a
   * count in their language's plural, and a time (ISO) in their zone and
   * on their clock. `values` has each in English, for the terminals. Left
   * out by a server from before them.
   */
  plurals?: Record<string, InstallationHealthPlural> | undefined;
  times?: Record<string, string> | undefined;
  // Where it is fixed: an Admin Dashboard page, a guide in the docs.
  adminPath: string | null;
  guidePath: string | null;
  // `words` and `fix` filled, for a terminal.
  sentence: string;
  fixSentence: string | null;
}

// A global probe that is behind, and since when (an ISO date).
export interface InstallationHealthProbeBehind {
  id: string;
  name: string;
  since: string;
  /*
   * What it is behind on (#9499): its monitor checks or its network device
   * polls. A probe behind on both is two entries. Left out by a reader from
   * before #9499, which read monitor checks only.
   */
  work?: ProbeBehindWork | undefined;
  /*
   * How far behind that work runs, in milliseconds: how long its
   * longest-waiting check, or poll, had waited past its time at the latest
   * reading (ProbeBehindUtil.getBehindByMs). Left out while no due time is
   * kept yet, and by a reader from before it was kept.
   */
  behindByMs?: number | undefined;
  /*
   * For network device polls: how many devices it polls a minute, how many
   * it needs to, and what to set to keep up (ProbeDevicePollCapacity,
   * #11880), when OneUptime can tell. Left out otherwise, and by a reader
   * that does not read it.
   */
  capacity?: ProbeDevicePollCapacity | undefined;
  /*
   * Whose settings in config.env the probe is set by, when Docker Compose
   * runs it and every copy of it says the same: GLOBAL_PROBE_2 for probe-2
   * (getProbeConfigEnvPrefix, #11880). Its fix then names its own setting.
   * Left out when OneUptime cannot tell, and by a reader that does not read
   * it: the fix then names both probes' settings.
   */
  configEnvPrefix?: string | undefined;
}

// Valkey INFO snapshot evaluated by the doctor (primary or dedicated queue instance).
export interface InstallationHealthValkeySnapshot {
  usedMemoryInBytes?: number | null | undefined;
  maxMemoryInBytes?: number | null | undefined;
  maxMemoryPolicy?: string | null | undefined;
  evictedKeys?: number | null | undefined;
  rejectedConnections?: number | null | undefined;
  rdbLastBgsaveStatus?: string | null | undefined;
  isAofEnabled?: boolean | null | undefined;
  aofLastWriteStatus?: string | null | undefined;
  aofLastBgrewriteStatus?: string | null | undefined;
}

// PostgreSQL saturation, lock-wait, wraparound, replica and session-setting signals.
export interface InstallationHealthPostgresSnapshot {
  activeConnections?: number | null | undefined;
  totalConnections?: number | null | undefined;
  maxConnections?: number | null | undefined;
  blockedQueries?: number | null | undefined;
  waitingOnLock?: number | null | undefined;
  maxXidAge?: number | null | undefined;
  readReplica?:
    | {
        configured: boolean;
        connected: boolean;
        fallbackCount?: number | null | undefined;
        error?: string | null | undefined;
      }
    | null
    | undefined;
  sessionDiagnostics?:
    | {
        startupParametersStripped: boolean;
        lockTimeoutStripped?: boolean | undefined;
        jitStripped?: boolean | undefined;
        statementTimeoutStripped?: boolean | undefined;
      }
    | null
    | undefined;
}

export interface InstallationHealthClickhousePartitionParts {
  table: string;
  partition: string;
  parts: number;
}

// ClickHouse backpressure, failed mutations, and per-partition active part pressure.
export interface InstallationHealthClickhouseSnapshot {
  isInsertBackpressureActive?: boolean | null | undefined;
  failedMutations?: number | null | undefined;
  maxPartsPerPartition?:
    | InstallationHealthClickhousePartitionParts
    | null
    | undefined;
}

// A private proxy IP shared by multiple signed-in users.
export interface InstallationHealthSharedVisitorAddress {
  address: string;
  people: number;
}

// Runtime security and environment variable traps.
export interface InstallationHealthRuntimeConfig {
  isTlsVerifyDisabled?: boolean | undefined;
  isEncryptionSecretShipped?: boolean | undefined;
  /*
   * What the app says once at boot (#12774, Server/Utils/InstanceHealth/
   * BootWarningFacts): REGISTER_PROBE_KEY and ONEUPTIME_SECRET unset or a
   * value the repository ships, the datastore passwords that still hold
   * one - their settings' names, never a value - and incoming email on
   * (INBOUND_EMAIL_DOMAIN) without a webhook secret OneUptime may use.
   * Left out by a server from before them.
   */
  isRegisterProbeKeyShipped?: boolean | undefined;
  isClusterKeyShipped?: boolean | undefined;
  shippedDatastorePasswords?: Array<string> | undefined;
  isInboundEmailSecretMissing?: boolean | undefined;
  /*
   * What the Helm chart found wrong with its values as it rendered (#12860,
   * Server/Utils/InstanceHealth/ChartFindings): null when the chart wrote
   * them and they could not be read; left out where no chart wrote them
   * (Docker Compose, a chart from before them).
   */
  chartFindings?: Array<InstallationHealthChartFinding> | null | undefined;
  // TELEMETRY_WAIT_FOR_ASYNC_INSERT off: writes acknowledged before ClickHouse stores them.
  isTelemetryFireAndForget?: boolean | undefined;
  /*
   * What the database's key check says of ENCRYPTION_SECRET (#12874,
   * Server/Utils/EncryptionKeyCheck): "matches", "mismatch" (the check, or
   * with none stored a sample of the values, does not decrypt), or
   * "unknown" (it could not be read). Left out by a server from before it.
   */
  encryptionKeyCheck?: "matches" | "mismatch" | "unknown" | undefined;
  isDevelopment?: boolean | undefined;
  invalidEnvVars?: Array<string> | undefined;
}

// An ACME TLS certificate that is expired, expiring soon, or failing renewal.
export interface InstallationHealthTlsCertificateIssue {
  domain: string;
  status: "expired" | "expiring_soon" | "healthy";
  daysUntilExpiry: number;
  recentOrderFailures: number;
  lastOrderError?: string | null | undefined;
}

// Enterprise Edition license health snapshot (skipped on Community and Cloud).
export interface InstallationHealthEnterpriseLicense {
  isEnterpriseLoaded: boolean;
  isBillingEnabled?: boolean | undefined;
  status: "missing" | "valid" | "grace" | "expired" | "invalid";
  graceReason?: "expired" | "unlicensed" | null | undefined;
  expiresAt?: string | null | undefined;
  graceEndsAt?: string | null | undefined;
  daysUntilExpiry?: number | null | undefined;
}

// Extended server sending channel health (WhatsApp, Telegram).
export interface InstallationHealthExtendedSendingChannel {
  channel: string;
  state: string;
  lastFailure?: string | null | undefined;
}

// The facts the server reads to answer.
export interface InstallationHealthFacts {
  isPostgresConnected: boolean;
  isClickhouseConnected: boolean;
  isValkeyConnected: boolean;
  // True when VALKEY_QUEUE_HOST / VALKEY_QUEUE_SENTINELS isolates queues onto a separate Valkey.
  isQueueValkeySeparate?: boolean | undefined;
  // Null or omitted when queues share primary Valkey.
  isQueueValkeyConnected?: boolean | null | undefined;
  valkeyHealth?: InstallationHealthValkeySnapshot | null | undefined;
  queueValkeyHealth?: InstallationHealthValkeySnapshot | null | undefined;
  postgresHealth?: InstallationHealthPostgresSnapshot | null | undefined;
  clickhouseHealth?: InstallationHealthClickhouseSnapshot | null | undefined;
  // Null when PostgreSQL does not answer: nothing can be said.
  migrations: {
    pending: number;
    // The latest failed attempt of a migration that is still pending.
    failure: {
      name: string;
      reason: string;
      at: string | null;
    } | null;
    // Migrations a newer OneUptime applied (#12775); left out by a server from before it.
    ahead?: InstallationHealthMigrationsAhead | null | undefined;
  } | null;
  clickhouseDisks: Array<{
    name: string;
    freeInBytes: number;
    totalInBytes: number;
  }>;
  // Each queue's waiting jobs, and whether a server works it (#12927).
  queues: Array<InstallationHealthQueue>;
  /*
   * Who works the queues on this install, for the fixes (#12927). Left out
   * by a reader that does not ask: the catalogue's fixes then.
   */
  queueWorkers?: InstallationHealthQueueWorkers | null | undefined;
  /*
   * OneUptime's own checks that are late (#12927). Null when they could not
   * be read; left out by a reader that does not ask.
   */
  ownChecks?: InstallationHealthOwnChecks | null | undefined;
  /*
   * The heartbeat someone outside watches (#12784): null on a server that
   * sends none, or while it could not be read; left out by a reader that
   * does not ask.
   */
  selfHeartbeat?: InstallationHealthSelfHeartbeat | null | undefined;
  /*
   * The global probes that are behind - their monitors checked, or their
   * network devices polled, later than their interval (#9488, #9499) - each
   * with since when and on what (ProbeBehind). Empty when none is; null
   * when it could not be read; left out by a reader that does not ask.
   */
  globalProbesBehind?: Array<InstallationHealthProbeBehind> | null | undefined;
  /*
   * The App replicas in an episode of refusing the probes their work
   * (#11323, ProbeSchedulingFleetMetrics.readWorkRefusals). Null when they
   * could not be read; left out by a reader that does not ask.
   */
  probeWorkRefusals?: ProbeWorkRefusals | null | undefined;
  /*
   * Per-replica probe self-diagnostics reported on POST /alive (#12026).
   * Null when unreadable; left out by a reader that does not ask.
   */
  probeFleetDiagnostics?: ProbeFleetDiagnosticsSummary | null | undefined;
  sharedVisitorAddresses?:
    | Array<InstallationHealthSharedVisitorAddress>
    | null
    | undefined;
  runtimeConfig?: InstallationHealthRuntimeConfig | null | undefined;
  tlsCertificateIssues?:
    | Array<InstallationHealthTlsCertificateIssue>
    | null
    | undefined;
  enterpriseLicense?: InstallationHealthEnterpriseLicense | null | undefined;
  extendedSendingChannels?:
    | Array<InstallationHealthExtendedSendingChannel>
    | null
    | undefined;
  version: {
    current: string;
    latest: string | null;
    isUpdateAvailable: boolean;
    isUpdateCheckDisabled: boolean;
  };
  // Null when it could not be read (PostgreSQL does not answer).
  serverSetup: ServerSetupChecklistAnswer | null;
  /*
   * What Admin Dashboard > Settings > Products reads (Server/Utils/
   * ServerProducts): null when it could not be read, left out by a reader
   * that does not ask.
   */
  serverProducts?: ServerProductsAnswer | null | undefined;
}

// A product, by its key and its English name, for a terminal.
export interface InstallationHealthProduct {
  product: ProductKey;
  title: string;
}

/*
 * WHICH PRODUCTS THIS SERVER SWITCHES OFF (#7481), for `npm run doctor`:
 * someone debugging a server from the command line ("where did Logs go?")
 * sees that a product is switched off, and what SERVER_PRODUCTS held that
 * the server did not know. Read from what Admin Dashboard > Settings >
 * Products reads (Types/Product/ServerProductsAnswer), with the products'
 * English names, as a terminal prints them. Facts, not findings: a product
 * an admin switched off is a choice, not a fault. SERVER_PRODUCTS itself is
 * not repeated - the answer carries no setting's value - only the names in
 * it the server did not know.
 */
export interface InstallationHealthProducts {
  // How many products a server can switch off, and how many of them are on.
  switchableCount: number;
  onCount: number;
  // The preset the switches match exactly, with its English name; null for a choice of one's own.
  preset: ServerProductsPreset | null;
  presetTitle: string | null;
  // Saved on the Admin Dashboard, or SERVER_PRODUCTS (every product on when it is unset).
  source: ServerProductsSource;
  // The products the switches leave off, in the menu's order.
  switchedOff: Array<InstallationHealthProduct>;
  // Names SERVER_PRODUCTS held that are neither a preset nor a product.
  unknownNames: Array<string>;
  // DISABLE_TELEMETRY_INGESTION is set, and the products it turns off.
  isTelemetryIngestionStopped: boolean;
  offByIngestion: Array<InstallationHealthProduct>;
  // Every telemetry product is switched off while ingestion still runs.
  shouldSuggestStoppingIngestion: boolean;
}

// At most this many unknown names, each at most this long: they are an operator's typing.
const MAX_UNKNOWN_NAMES: number = 10;
const MAX_UNKNOWN_NAME_LENGTH: number = 60;

// The body of /api/admin/health/doctor's answer, to a GET and to a POST.
export interface InstallationHealthAnswer {
  findings: Array<InstallationHealthFinding>;
  checked: Array<InstallationHealthCheck>;
  version: InstallationHealthFacts["version"];
  /*
   * Which products this server switches off (#7481). Null when it could not
   * be read, and from a server older than this field.
   */
  products: InstallationHealthProducts | null;
  /*
   * The heartbeat someone outside watches (#12784), for the card's line:
   * when the last was sent, to which host, and what it answered. Null or
   * left out on a server that sends none, and from one older than this.
   */
  selfHeartbeat?: InstallationHealthSelfHeartbeat | null | undefined;
  /*
   * A proof this installation answers at its custom-domain-readiness
   * address (CustomDomainServerReadiness): `npm run doctor` asks HOST for
   * it from outside the containers, to tell this OneUptime from another
   * server. Only the answer to the POST, which the cluster key opens,
   * carries one: null in the Admin Dashboard's answer to its GET.
   */
  addressProof: string | null;
  checkedAt: string;
}

const GIGABYTE: number = 1000 * 1000 * 1000;

const COUNT_PLACEHOLDER: RegExp = /\{\{count\}\}/g;

// A count's English words: "11 hours", "1 probe".
const englishPlural: (plural: InstallationHealthPlural) => string = (
  plural: InstallationHealthPlural,
): string => {
  return (plural.count === 1 ? plural.one : plural.other).replace(
    COUNT_PLACEHOLDER,
    String(plural.count),
  );
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown, limit?: number) => string | null = (
  value: unknown,
  limit: number = 2000,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, limit) : null;
};

export default class InstallationHealthUtil {
  /*
   * Bytes as people read a disk: "8.4 GB", "120 GB", "512 MB", the figure
   * held to its unit by a no-break space: a value in a translated sentence
   * is put in as it is written (#8457).
   */
  public static formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes < 0) {
      return "0\u00A0MB";
    }

    if (bytes < GIGABYTE) {
      return `${Math.round(bytes / (1000 * 1000))}\u00A0MB`;
    }

    const gigabytes: number = bytes / GIGABYTE;

    return `${gigabytes >= 10 ? Math.round(gigabytes) : Math.round(gigabytes * 10) / 10}\u00A0GB`;
  }

  // A date as a terminal and a browser alike read it: "2026-11-12 14:05 UTC".
  public static formatTime(value: string | null): string {
    if (!value) {
      return "an unknown date";
    }

    const date: Date = new Date(value);

    if (Number.isNaN(date.getTime())) {
      return "an unknown date";
    }

    return `${date.toISOString().slice(0, 16).replace("T", " ")} UTC`;
  }

  /*
   * A finding. A placeholder in `plurals` or `times` is put into `values`
   * in English too - a count's English plural, a time in UTC
   * (formatTime) - so `sentence` and `fixSentence` read whole.
   */
  public static finding(data: {
    id: string;
    level: InstallationHealthLevel;
    title: string;
    words: string;
    fix: string | null;
    values?: Record<string, string> | undefined;
    plurals?: Record<string, InstallationHealthPlural> | undefined;
    times?: Record<string, string> | undefined;
    adminPath?: string | null | undefined;
    guidePath?: string | null | undefined;
  }): InstallationHealthFinding {
    const values: Record<string, string> = { ...(data.values || {}) };

    for (const [key, plural] of Object.entries(data.plurals || {})) {
      values[key] = englishPlural(plural);
    }

    for (const [key, time] of Object.entries(data.times || {})) {
      values[key] = InstallationHealthUtil.formatTime(time);
    }

    const finding: InstallationHealthFinding = {
      id: data.id,
      level: data.level,
      title: data.title,
      words: data.words,
      fix: data.fix,
      values: values,
      adminPath: data.adminPath || null,
      guidePath: data.guidePath || null,
      sentence: fillTemplate(data.words, values),
      fixSentence: data.fix ? fillTemplate(data.fix, values) : null,
    };

    if (data.plurals && Object.keys(data.plurals).length > 0) {
      finding.plurals = data.plurals;
    }

    if (data.times && Object.keys(data.times).length > 0) {
      finding.times = data.times;
    }

    return finding;
  }

  private static ofCatalogue(data: {
    id: InstallationHealthFindingId;
    level: InstallationHealthLevel;
    values?: Record<string, string> | undefined;
    plurals?: Record<string, InstallationHealthPlural> | undefined;
    times?: Record<string, string> | undefined;
    adminPath?: string | null | undefined;
    guidePath?: string | null | undefined;
  }): InstallationHealthFinding {
    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[data.id];

    return InstallationHealthUtil.finding({
      id: data.id,
      level: data.level,
      title: words.title,
      words: words.words,
      fix: words.fix,
      values: data.values,
      plurals: data.plurals,
      times: data.times,
      adminPath: data.adminPath,
      guidePath: data.guidePath,
    });
  }

  // The datastores: each one that does not answer is something to fix.
  public static datastoreFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [];
    const datastores: Array<{
      id: InstallationHealthFindingId;
      isConnected: boolean;
      adminPath: string;
    }> = [
      {
        id: InstallationHealthFindingId.Postgres,
        isConnected: facts.isPostgresConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
      },
      {
        id: InstallationHealthFindingId.Clickhouse,
        isConnected: facts.isClickhouseConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      },
      {
        id: InstallationHealthFindingId.Valkey,
        isConnected: facts.isValkeyConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      },
    ];

    if (facts.isQueueValkeySeparate && facts.isQueueValkeyConnected === false) {
      datastores.push({
        id: InstallationHealthFindingId.QueueValkey,
        isConnected: false,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      });
    }

    for (const datastore of datastores) {
      if (!datastore.isConnected) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: datastore.id,
            level: InstallationHealthLevel.Fix,
            adminPath: datastore.adminPath,
          }),
        );
      }
    }

    return findings;
  }

  private static evaluateOneValkeySnapshot(data: {
    snapshot: InstallationHealthValkeySnapshot | null | undefined;
    instance: string;
    idSuffix: string;
  }): Array<InstallationHealthFinding> {
    const snapshot: InstallationHealthValkeySnapshot | null | undefined =
      data.snapshot;

    if (!snapshot) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const findingId: (base: InstallationHealthFindingId) => string = (
      base: InstallationHealthFindingId,
    ): string => {
      return data.idSuffix ? `${base}${data.idSuffix}` : base;
    };

    const policy: string = (snapshot.maxMemoryPolicy || "").trim();

    if (
      policy &&
      policy.toLowerCase() !== "unknown" &&
      policy.toLowerCase() !== "noeviction"
    ) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ValkeyEvictionPolicy
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyEvictionPolicy),
          level: InstallationHealthLevel.Fix,
          title: words.title,
          words: words.words,
          fix: words.fix,
          values: { instance: data.instance, policy: policy },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        }),
      );
    }

    if (
      typeof snapshot.maxMemoryInBytes === "number" &&
      Number.isFinite(snapshot.maxMemoryInBytes) &&
      snapshot.maxMemoryInBytes > 0 &&
      typeof snapshot.usedMemoryInBytes === "number" &&
      Number.isFinite(snapshot.usedMemoryInBytes) &&
      snapshot.usedMemoryInBytes >= 0
    ) {
      const percent: number =
        (snapshot.usedMemoryInBytes / snapshot.maxMemoryInBytes) * 100;

      if (percent >= VALKEY_MEMORY_WARN_PERCENT) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory];

        findings.push(
          InstallationHealthUtil.finding({
            id: findingId(InstallationHealthFindingId.ValkeyMemory),
            level:
              percent >= VALKEY_MEMORY_FIX_PERCENT
                ? InstallationHealthLevel.Fix
                : InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: {
              instance: data.instance,
              percent: String(Math.round(percent)),
              used: InstallationHealthUtil.formatBytes(
                snapshot.usedMemoryInBytes,
              ),
              max: InstallationHealthUtil.formatBytes(
                snapshot.maxMemoryInBytes,
              ),
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
          }),
        );
      }
    }

    if (
      typeof snapshot.evictedKeys === "number" &&
      Number.isFinite(snapshot.evictedKeys) &&
      snapshot.evictedKeys > 0
    ) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyEvictions];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyEvictions),
          level: InstallationHealthLevel.Fix,
          title: words.title,
          words: words.words,
          fix: words.fix,
          values: {
            instance: data.instance,
            count: String(Math.floor(snapshot.evictedKeys)),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        }),
      );
    }

    if (
      typeof snapshot.rejectedConnections === "number" &&
      Number.isFinite(snapshot.rejectedConnections) &&
      snapshot.rejectedConnections > 0
    ) {
      const count: number = Math.floor(snapshot.rejectedConnections);
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ValkeyRejectedConnections
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyRejectedConnections),
          level:
            count >= VALKEY_REJECTED_CONNECTIONS_FIX_COUNT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          title: words.title,
          words: words.words,
          fix: words.fix,
          values: { instance: data.instance, count: String(count) },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        }),
      );
    }

    const isFailedStatus: (status: string | null | undefined) => boolean = (
      status: string | null | undefined,
    ): boolean => {
      const normalized: string = (status || "").trim().toLowerCase();

      return Boolean(
        normalized && normalized !== "ok" && normalized !== "unknown",
      );
    };

    const rdbFailed: boolean = isFailedStatus(snapshot.rdbLastBgsaveStatus);
    const aofFailed: boolean =
      snapshot.isAofEnabled !== false &&
      (isFailedStatus(snapshot.aofLastWriteStatus) ||
        isFailedStatus(snapshot.aofLastBgrewriteStatus));

    if (rdbFailed || aofFailed) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ValkeyPersistenceFailed
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyPersistenceFailed),
          level: InstallationHealthLevel.Fix,
          title: words.title,
          words: words.words,
          fix: words.fix,
          values: { instance: data.instance },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        }),
      );
    }

    return findings;
  }

  public static valkeyHealthFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    return [
      ...InstallationHealthUtil.evaluateOneValkeySnapshot({
        snapshot: facts.valkeyHealth,
        instance: "Valkey",
        idSuffix: "",
      }),
      ...InstallationHealthUtil.evaluateOneValkeySnapshot({
        snapshot: facts.queueValkeyHealth,
        instance: "Queue Valkey",
        idSuffix: "-queue",
      }),
    ];
  }

  public static postgresHealthFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const pg: InstallationHealthPostgresSnapshot | null | undefined =
      facts.postgresHealth;

    if (!pg) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];

    const usedConnections: number | null =
      typeof pg.totalConnections === "number" &&
      Number.isFinite(pg.totalConnections)
        ? pg.totalConnections
        : typeof pg.activeConnections === "number" &&
            Number.isFinite(pg.activeConnections)
          ? pg.activeConnections
          : null;

    if (
      usedConnections !== null &&
      usedConnections >= 0 &&
      typeof pg.maxConnections === "number" &&
      Number.isFinite(pg.maxConnections) &&
      pg.maxConnections > 0
    ) {
      const percent: number = (usedConnections / pg.maxConnections) * 100;

      if (percent >= POSTGRES_CONNECTIONS_WARN_PERCENT) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.PostgresConnections,
            level:
              percent >= POSTGRES_CONNECTIONS_FIX_PERCENT
                ? InstallationHealthLevel.Fix
                : InstallationHealthLevel.Warn,
            values: {
              active: String(Math.floor(usedConnections)),
              max: String(Math.floor(pg.maxConnections)),
              percent: String(Math.round(percent)),
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
          }),
        );
      }
    }

    const blockedCount: number = Math.max(
      typeof pg.blockedQueries === "number" &&
        Number.isFinite(pg.blockedQueries)
        ? Math.floor(pg.blockedQueries)
        : 0,
      typeof pg.waitingOnLock === "number" && Number.isFinite(pg.waitingOnLock)
        ? Math.floor(pg.waitingOnLock)
        : 0,
    );

    if (blockedCount > 0) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.PostgresBlockedQueries,
          level:
            blockedCount >= POSTGRES_BLOCKED_QUERIES_FIX_COUNT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          values: { count: String(blockedCount) },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        }),
      );
    }

    if (
      typeof pg.maxXidAge === "number" &&
      Number.isFinite(pg.maxXidAge) &&
      pg.maxXidAge > 0
    ) {
      const wraparoundPercent: number =
        (pg.maxXidAge / POSTGRES_XID_WRAPAROUND_LIMIT) * 100;

      if (wraparoundPercent >= POSTGRES_WRAPAROUND_WARN_PERCENT) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.PostgresWraparound,
            level:
              wraparoundPercent >= POSTGRES_WRAPAROUND_FIX_PERCENT
                ? InstallationHealthLevel.Fix
                : InstallationHealthLevel.Warn,
            values: { percent: String(Math.round(wraparoundPercent)) },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
          }),
        );
      }
    }

    if (pg.readReplica && pg.readReplica.configured) {
      if (!pg.readReplica.connected) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.PostgresReadReplica,
            level: InstallationHealthLevel.Fix,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
          }),
        );
      } else if (
        typeof pg.readReplica.fallbackCount === "number" &&
        Number.isFinite(pg.readReplica.fallbackCount) &&
        pg.readReplica.fallbackCount > 0
      ) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.PostgresReadReplica
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: InstallationHealthFindingId.PostgresReadReplica,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
            fix: words.fix,
            values: { count: String(Math.floor(pg.readReplica.fallbackCount)) },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
          }),
        );
      }
    }

    if (
      pg.sessionDiagnostics &&
      (pg.sessionDiagnostics.startupParametersStripped ||
        pg.sessionDiagnostics.lockTimeoutStripped ||
        pg.sessionDiagnostics.jitStripped)
    ) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.PostgresStartupParamsStripped,
          level: InstallationHealthLevel.Warn,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        }),
      );
    }

    return findings;
  }

  public static clickhouseHealthFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const ch: InstallationHealthClickhouseSnapshot | null | undefined =
      facts.clickhouseHealth;

    if (!ch) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];

    if (ch.isInsertBackpressureActive === true) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ClickhouseInsertBackpressure,
          level: InstallationHealthLevel.Fix,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    if (
      typeof ch.failedMutations === "number" &&
      Number.isFinite(ch.failedMutations) &&
      ch.failedMutations > 0
    ) {
      const count: number = Math.floor(ch.failedMutations);

      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ClickhouseFailedMutations,
          level:
            count >= CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          values: { count: String(count) },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    if (
      ch.maxPartsPerPartition &&
      typeof ch.maxPartsPerPartition.parts === "number" &&
      Number.isFinite(ch.maxPartsPerPartition.parts) &&
      ch.maxPartsPerPartition.parts >= CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT
    ) {
      const parts: number = Math.floor(ch.maxPartsPerPartition.parts);

      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ClickhouseTooManyParts,
          level:
            parts >= CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          values: {
            partition: ch.maxPartsPerPartition.partition || "unknown",
            table: ch.maxPartsPerPartition.table || "unknown",
            parts: String(parts),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    return findings;
  }

  public static probeFleetFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const fleet: ProbeFleetDiagnosticsSummary | null | undefined =
      facts.probeFleetDiagnostics;

    if (!fleet || !Array.isArray(fleet.probes) || fleet.probes.length === 0) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];

    for (const probeEntry of fleet.probes as Array<ProbeFleetProbeDiagnostics>) {
      const probeName: string = probeEntry.probeName || probeEntry.probeId;
      const counts: Partial<Record<ProbeReplicaIssueKind, number>> =
        probeEntry.evaluation?.issueCountsByKind || {};
      const replicas: Array<ProbeReplicaDiagnostics> =
        probeEntry.replicas || [];

      if ((counts[ProbeReplicaIssueKind.InvertedBatching] || 0) > 0) {
        const worst: ProbeReplicaDiagnostics | undefined = replicas.find(
          (replica: ProbeReplicaDiagnostics): boolean => {
            return replica.invertedBatching;
          },
        );
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbeInvertedBatching
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeInvertedBatching}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: {
              probe: probeName,
              workers: String(worst?.monitoringWorkers ?? 0),
              fetchLimit: String(worst?.monitorFetchLimit ?? 0),
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      if ((counts[ProbeReplicaIssueKind.IcmpUnavailable] || 0) > 0) {
        const affected: ProbeReplicaDiagnostics | undefined = replicas.find(
          (replica: ProbeReplicaDiagnostics): boolean => {
            return (
              !replica.icmpCapable ||
              replica.icmpFallbackActive ||
              Boolean(replica.icmpError)
            );
          },
        );
        const reason: string =
          affected?.icmpError?.trim() ||
          (affected?.icmpFallbackActive
            ? "native ICMP unavailable; falling back to TCP port 80."
            : "native ICMP sockets are unavailable.");
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbeIcmpUnavailable
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeIcmpUnavailable}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: {
              probe: probeName,
              reason: reason,
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      if (
        (counts[ProbeReplicaIssueKind.PlaywrightNotReady] || 0) > 0 ||
        (counts[ProbeReplicaIssueKind.LowDevShm] || 0) > 0
      ) {
        const affected: ProbeReplicaDiagnostics | undefined = replicas.find(
          (replica: ProbeReplicaDiagnostics): boolean => {
            return (
              !replica.playwrightReady ||
              Boolean(replica.playwrightError) ||
              (replica.devShmFreeBytes !== null &&
                replica.devShmFreeBytes < 128 * 1024 * 1024)
            );
          },
        );
        const reason: string =
          affected?.playwrightError?.trim() ||
          (affected &&
          affected.devShmFreeBytes !== null &&
          affected.devShmFreeBytes < 128 * 1024 * 1024
            ? `/dev/shm has only ${InstallationHealthUtil.formatBytes(affected.devShmFreeBytes)} free.`
            : "Playwright Chromium browser runtime is not ready.");
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbePlaywrightUnavailable
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbePlaywrightUnavailable}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: {
              probe: probeName,
              reason: reason,
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      if (
        (counts[ProbeReplicaIssueKind.BatcherDrops] || 0) > 0 ||
        (counts[ProbeReplicaIssueKind.SyntheticSaturated] || 0) > 0 ||
        (counts[ProbeReplicaIssueKind.DevicePollSaturated] || 0) > 0 ||
        (counts[ProbeReplicaIssueKind.HighEventLoopDrift] || 0) > 0
      ) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbeReplicaDegraded
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeReplicaDegraded}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: { probe: probeName },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }
    }

    return findings;
  }

  public static runtimeConfigFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [];

    if (
      Array.isArray(facts.sharedVisitorAddresses) &&
      facts.sharedVisitorAddresses.length > 0 &&
      facts.sharedVisitorAddresses[0]?.address
    ) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.SharedVisitorAddresses,
          level: InstallationHealthLevel.Warn,
          values: { ip: facts.sharedVisitorAddresses[0].address },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
        }),
      );
    }

    const config: InstallationHealthRuntimeConfig | null | undefined =
      facts.runtimeConfig;

    if (config) {
      if (config.isTlsVerifyDisabled === true) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.InsecureTlsBypass,
            level: InstallationHealthLevel.Fix,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
          }),
        );
      }

      if (
        config.isEncryptionSecretShipped === true &&
        config.isDevelopment !== true
      ) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.ShippedEncryptionSecret,
            level: InstallationHealthLevel.Fix,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.setup,
          }),
        );
      }

      findings.push(
        ...InstallationHealthUtil.bootWarningFindings(config, facts),
      );

      if (config.isTelemetryFireAndForget === true) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.TelemetryFireAndForget,
            level: InstallationHealthLevel.Warn,
            guidePath: INSTALLATION_HEALTH_GUIDES.changedDefaults,
          }),
        );
      }

      /*
       * Every edition, and in development too: a key the data was not
       * written with breaks it wherever it runs (#12874). Not checked is
       * said only while PostgreSQL answers; when it does not, its own
       * finding says so.
       */
      if (config.encryptionKeyCheck === "mismatch") {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.EncryptionSecretMismatch,
            level: InstallationHealthLevel.Fix,
            guidePath: INSTALLATION_HEALTH_GUIDES.encryptionSecretMismatch,
          }),
        );
      } else if (
        config.encryptionKeyCheck === "unknown" &&
        facts.isPostgresConnected
      ) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.EncryptionSecretUnchecked,
            level: InstallationHealthLevel.Warn,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
          }),
        );
      }

      if (
        Array.isArray(config.invalidEnvVars) &&
        config.invalidEnvVars.length > 0
      ) {
        const uniqueVars: Array<string> = Array.from(
          new Set(
            config.invalidEnvVars
              .map((name: string): string => {
                return name.trim();
              })
              .filter(Boolean),
          ),
        );

        if (uniqueVars.length > 0) {
          findings.push(
            InstallationHealthUtil.ofCatalogue({
              id: InstallationHealthFindingId.InvalidEnvironmentConfig,
              level: InstallationHealthLevel.Warn,
              values: { vars: uniqueVars.join(", ") },
              adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
            }),
          );
        }
      }

      // What the Helm chart found wrong with its values as it rendered (#12860).
      InstallationHealthUtil.addChartConfigurationFindings(config, findings);
    }

    return findings;
  }

  /*
   * What the Helm chart found wrong with its values as it rendered (#12860,
   * ChartFindings): the warnings helm install and helm upgrade print, which
   * Argo CD never shows. Each in the chart's words, English as helm prints
   * them, and with the value to change: something to fix where the chart
   * says ACTION REQUIRED, worth a look otherwise. One the app says too is
   * said once, in the chart's words, with the app's links
   * (judgeChartFindings). Findings the chart wrote and that could not be
   * read are said, never taken for none.
   */
  private static addChartConfigurationFindings(
    config: InstallationHealthRuntimeConfig,
    findings: Array<InstallationHealthFinding>,
  ): void {
    if (config.chartFindings === null) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ChartConfiguration,
          level: InstallationHealthLevel.Warn,
        }),
      );
      return;
    }

    if (!Array.isArray(config.chartFindings)) {
      return;
    }

    const judged: {
      say: Array<InstallationHealthChartFinding>;
      replaces: Array<string>;
    } = judgeChartFindings({
      chartFindings: config.chartFindings,
      appSays: {
        [InstallationHealthFindingId.InboundEmailSecretMissing]:
          config.isInboundEmailSecretMissing,
      },
    });
    const replaced: Map<string, InstallationHealthFinding> = new Map<
      string,
      InstallationHealthFinding
    >();

    for (let index: number = findings.length - 1; index >= 0; index--) {
      const finding: InstallationHealthFinding = findings[index]!;

      if (judged.replaces.includes(finding.id)) {
        replaced.set(finding.id, finding);
        findings.splice(index, 1);
      }
    }

    for (const chartFinding of judged.say) {
      const stoodFor: InstallationHealthFinding | undefined =
        chartFinding.covers ? replaced.get(chartFinding.covers) : undefined;

      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.ChartConfiguration}-${chartFinding.id}`,
          level:
            chartFinding.level === "fix"
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          title:
            INSTALLATION_HEALTH_WORDS[
              InstallationHealthFindingId.ChartConfiguration
            ].title,
          words: chartFinding.words,
          fix: chartFinding.fix,
          values: chartFinding.setting ? { setting: chartFinding.setting } : {},
          adminPath: stoodFor?.adminPath,
          guidePath: stoodFor?.guidePath,
        }),
      );
    }
  }

  /*
   * What the app says once at boot about its settings (#12774), by the
   * setting's name and never its value:
   *
   *   - REGISTER_PROBE_KEY refused: no global probe can register, something
   *     to fix while global probes are expected, and only worth a look once
   *     an admin chose to do without them (the setup checklist's Probes
   *     step);
   *   - ONEUPTIME_SECRET refused from every caller: OneUptime's own services
   *     use a key of the installation's own instead, so only a caller from
   *     outside fails, worth a look;
   *   - datastore passwords still public, worth a look: the app cannot
   *     change a datastore's password, and OneUptime works;
   *   - incoming email refused, something to fix while it is on.
   *
   * The three secrets are silent in development, as the encryption secret
   * is. Email that is refused is refused there too.
   */
  private static bootWarningFindings(
    config: InstallationHealthRuntimeConfig,
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [];
    const isDevelopment: boolean = config.isDevelopment === true;

    if (config.isRegisterProbeKeyShipped === true && !isDevelopment) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ShippedProbeKey,
          level: InstallationHealthUtil.isProbesStepSkipped(facts)
            ? InstallationHealthLevel.Warn
            : InstallationHealthLevel.Fix,
          guidePath: INSTALLATION_HEALTH_GUIDES.registerProbeKey,
        }),
      );
    }

    if (config.isClusterKeyShipped === true && !isDevelopment) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ShippedClusterKey,
          level: InstallationHealthLevel.Warn,
          guidePath: INSTALLATION_HEALTH_GUIDES.oneuptimeSecret,
        }),
      );
    }

    const datastorePasswords: Array<string> =
      InstallationHealthUtil.settingNames(config.shippedDatastorePasswords);

    if (datastorePasswords.length > 0 && !isDevelopment) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ShippedDatastorePassword,
          level: InstallationHealthLevel.Warn,
          values: { settings: datastorePasswords.join(", ") },
          guidePath: INSTALLATION_HEALTH_GUIDES.datastorePasswords,
        }),
      );
    }

    if (config.isInboundEmailSecretMissing === true) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.InboundEmailSecretMissing,
          level: InstallationHealthLevel.Fix,
          guidePath: INSTALLATION_HEALTH_GUIDES.inboundEmailSecret,
        }),
      );
    }

    return findings;
  }

  /*
   * Settings' names as a finding shows them: each an environment variable's
   * name, once. Anything else is left out, so that a value handed over by
   * mistake is never shown.
   */
  private static settingNames(names: Array<string> | undefined): Array<string> {
    const kept: Array<string> = [];
    const settingName: RegExp = /^[A-Z][A-Z0-9_]{0,99}$/;

    for (const name of Array.isArray(names) ? names : []) {
      const trimmed: string = typeof name === "string" ? name.trim() : "";

      if (settingName.test(trimmed) && !kept.includes(trimmed)) {
        kept.push(trimmed);
      }
    }

    return kept;
  }

  /*
   * Whether an admin chose to do without global probes: the setup
   * checklist's Probes step skipped. Unread, they are expected, as Docker
   * Compose and the Helm chart both run global probes from the start.
   */
  private static isProbesStepSkipped(facts: InstallationHealthFacts): boolean {
    return Boolean(
      facts.serverSetup?.checks.some(
        (check: ServerSetupCheckResult): boolean => {
          return (
            check.id === ServerSetupCheckId.Probes &&
            check.status === ServerSetupStatus.Skipped
          );
        },
      ),
    );
  }

  public static tlsCertificateFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (
      !Array.isArray(facts.tlsCertificateIssues) ||
      facts.tlsCertificateIssues.length === 0
    ) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TlsCertificateExpiry
      ];

    for (const cert of facts.tlsCertificateIssues) {
      const domain: string = (cert.domain || "").trim();

      if (!domain) {
        continue;
      }

      if (cert.status === "expired") {
        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words: catalogue.words,
            fix: catalogue.fix,
            values: { domain },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
          }),
        );
        continue;
      }

      if (cert.recentOrderFailures >= TLS_CERT_REPEATED_FAILURE_FIX_COUNT) {
        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words: INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
            fix: catalogue.fix,
            values: { domain },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
          }),
        );
        continue;
      }

      if (cert.status === "expiring_soon") {
        const days: number = Math.max(1, Math.floor(cert.daysUntilExpiry));

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
            level: InstallationHealthLevel.Warn,
            title: catalogue.title,
            words: INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
            fix: catalogue.fix,
            values: { domain },
            plurals: {
              expiresIn: {
                count: days,
                ...INSTALLATION_HEALTH_BEHIND_BY.day,
              },
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.host,
          }),
        );
      }
    }

    return findings;
  }

  public static enterpriseLicenseFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const license: InstallationHealthEnterpriseLicense | null | undefined =
      facts.enterpriseLicense;

    if (!license || !license.isEnterpriseLoaded || license.isBillingEnabled) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.EnterpriseLicenseExpiring
      ];

    if (
      license.status === "expired" ||
      license.status === "invalid" ||
      (license.status === "missing" && Boolean(license.graceEndsAt))
    ) {
      return [
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.EnterpriseLicenseExpiring,
          level: InstallationHealthLevel.Fix,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.license,
        }),
      ];
    }

    if (license.status === "grace") {
      const days: number | null =
        typeof license.daysUntilExpiry === "number" &&
        Number.isFinite(license.daysUntilExpiry)
          ? Math.max(1, Math.floor(license.daysUntilExpiry))
          : null;

      if (days !== null) {
        return [
          InstallationHealthUtil.finding({
            id: InstallationHealthFindingId.EnterpriseLicenseExpiring,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words: INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
            fix: catalogue.fix,
            plurals: {
              expiresIn: {
                count: days,
                ...INSTALLATION_HEALTH_BEHIND_BY.day,
              },
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.license,
          }),
        ];
      }

      return [
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.EnterpriseLicenseExpiring,
          level: InstallationHealthLevel.Fix,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.license,
        }),
      ];
    }

    if (
      license.status === "valid" &&
      typeof license.daysUntilExpiry === "number" &&
      Number.isFinite(license.daysUntilExpiry) &&
      license.daysUntilExpiry >= 0 &&
      license.daysUntilExpiry <= ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS
    ) {
      const days: number = Math.max(1, Math.floor(license.daysUntilExpiry));

      return [
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.EnterpriseLicenseExpiring,
          level: InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
          fix: catalogue.fix,
          plurals: {
            expiresIn: {
              count: days,
              ...INSTALLATION_HEALTH_BEHIND_BY.day,
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.license,
        }),
      ];
    }

    return [];
  }

  public static extendedSendingChannelFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (
      !Array.isArray(facts.extendedSendingChannels) ||
      facts.extendedSendingChannels.length === 0
    ) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ExtendedSendingChannelFailing
      ];

    for (const entry of facts.extendedSendingChannels) {
      if (entry.state !== ServerSendingState.Failing) {
        continue;
      }

      const key: string = (entry.channel || "").trim().toLowerCase();

      if (!key) {
        continue;
      }

      const displayChannel: string =
        key === "whatsapp"
          ? "WhatsApp"
          : key === "telegram"
            ? "Telegram"
            : entry.channel.trim();
      const adminPath: string =
        key === "whatsapp"
          ? INSTALLATION_HEALTH_ADMIN_PATHS.whatsapp
          : key === "telegram"
            ? INSTALLATION_HEALTH_ADMIN_PATHS.telegram
            : INSTALLATION_HEALTH_ADMIN_PATHS.setup;

      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.ExtendedSendingChannelFailing}-${key}`,
          level: InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: catalogue.words,
          fix: catalogue.fix,
          values: {
            channel: displayChannel,
            error: entry.lastFailure?.trim() || "Unknown error.",
          },
          adminPath: adminPath,
        }),
      );
    }

    return findings;
  }

  /*
   * The migrations: one that failed and is still pending is something to
   * fix; pending ones alone are worth a look (they run while the app
   * starts).
   */
  public static migrationFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const migrations: InstallationHealthFacts["migrations"] = facts.migrations;

    if (!migrations || migrations.pending <= 0) {
      return [];
    }

    if (migrations.failure) {
      return [
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.MigrationFailed,
          level: InstallationHealthLevel.Fix,
          values: {
            name: migrations.failure.name,
            time: InstallationHealthUtil.formatTime(migrations.failure.at),
            reason: migrations.failure.reason,
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
        }),
      ];
    }

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.MigrationsPending,
        level: InstallationHealthLevel.Warn,
        values: { count: String(migrations.pending) },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
      }),
    ];
  }

  /*
   * A database a newer OneUptime migrated (#12775): worth a look, never
   * more, since a documented rollback is one and nothing stops. How many
   * migrations this version does not know, and the newer version that ran
   * on it, from when, where that version recorded it.
   */
  public static databaseAheadFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const ahead: InstallationHealthMigrationsAhead | null | undefined =
      facts.migrations?.ahead;

    if (!ahead || !(ahead.count > 0)) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.DatabaseNewerThanApp
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.DatabaseNewerThanApp,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: ahead.migratedBy
          ? INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS
          : catalogue.words,
        fix: catalogue.fix,
        values: ahead.migratedBy ? { version: ahead.migratedBy.version } : {},
        plurals: {
          migrations: {
            count: ahead.count,
            ...INSTALLATION_HEALTH_MIGRATIONS,
          },
        },
        times: ahead.migratedBy ? { time: ahead.migratedBy.at } : undefined,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
        guidePath: INSTALLATION_HEALTH_GUIDES.upgrading,
      }),
    ];
  }

  // ClickHouse's fullest disk, when it is short of room.
  public static diskFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    let fullest: InstallationHealthFacts["clickhouseDisks"][number] | null =
      null;
    let fullestFreePercent: number = 100;

    for (const disk of facts.clickhouseDisks) {
      if (!(disk.totalInBytes > 0) || !(disk.freeInBytes >= 0)) {
        continue;
      }

      const freePercent: number = (disk.freeInBytes / disk.totalInBytes) * 100;

      if (!fullest || freePercent < fullestFreePercent) {
        fullest = disk;
        fullestFreePercent = freePercent;
      }
    }

    if (!fullest || fullestFreePercent >= CLICKHOUSE_DISK_WARN_FREE_PERCENT) {
      return [];
    }

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.ClickhouseDisk,
        level:
          fullestFreePercent < CLICKHOUSE_DISK_FIX_FREE_PERCENT
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
        values: {
          disk: fullest.name,
          free: InstallationHealthUtil.formatBytes(fullest.freeInBytes),
          total: InstallationHealthUtil.formatBytes(fullest.totalInBytes),
        },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      }),
    ];
  }

  /*
   * The queue furthest behind, when one is. A queue no server works is not
   * behind: queueWorkerFindings names it. Its fix names who works the queue
   * on this install (#12927), and its guide is one every edition can open.
   */
  public static queueFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    let behind: { name: string; waiting: number } | null = null;

    for (const queue of facts.queues) {
      if (
        queue.waiting > QUEUE_BACKLOG_LIMIT &&
        queue.workers !== 0 &&
        (!behind || queue.waiting > behind.waiting)
      ) {
        behind = queue;
      }
    }

    if (!behind) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.QueueBacklog];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.QueueBacklog,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: catalogue.words,
        fix:
          QueueWorkersHealthUtil.getBacklogFix(
            facts.queueWorkers,
            behind.name,
          ) || catalogue.fix,
        values: { count: String(behind.waiting), queue: behind.name },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
      }),
    ];
  }

  /*
   * The queues no server takes jobs from, in one finding (#12927): read on
   * workers === 0 alone, never on what waits - with no worker, BullMQ never
   * moves a scheduled job's run to the wait list, so WorkerCritical and
   * Worker show nothing waiting. Something to fix when paging or
   * notifications stop, worth a look for the other queues; the fix is the
   * install's. A queue whose workers could not be counted - a Valkey that
   * refuses CLIENT LIST - is never said to have none. Then the queue with
   * the most scheduled jobs overdue though a server may be connected to it:
   * one that stopped taking jobs.
   */
  public static queueWorkerFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const verdict: QueueWorkersVerdict = QueueWorkersHealthUtil.judge(
      facts.queues,
    );
    const findings: Array<InstallationHealthFinding> = [];

    if (verdict.withoutWorkers.length > 0) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NoQueueWorkers];
      const words: { words: string; isFix: boolean } =
        QueueWorkersHealthUtil.getNoWorkersWords(verdict.withoutWorkers);
      const fix: { fix: string; values: Record<string, string> } | null =
        QueueWorkersHealthUtil.getNoWorkersFix(
          facts.queueWorkers,
          verdict.withoutWorkers,
        );

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.NoQueueWorkers,
          level: words.isFix
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: words.words,
          fix: fix ? fix.fix : catalogue.fix,
          values: {
            queues: verdict.withoutWorkers.join(", "),
            ...(fix ? fix.values : {}),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
          guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
        }),
      );
    }

    if (verdict.overdue) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ScheduledJobsOverdue,
          level: InstallationHealthLevel.Warn,
          values: { queue: verdict.overdue.name },
          plurals: {
            jobs: {
              count: verdict.overdue.count,
              ...INSTALLATION_HEALTH_SCHEDULED_JOBS,
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
          guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
        }),
      );
    }

    return findings;
  }

  /*
   * OneUptime's own checks - master admins' alerts, and the capacity emails
   * - that have not run for 15 minutes (#12927): something to fix, since
   * nothing else would say so. Since when is the earlier of the late ones.
   */
  public static ownCheckFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const late: { since: string; isAlertsLate: boolean } | null =
      QueueWorkersHealthUtil.getOwnChecksLate(facts.ownChecks);

    if (!late) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.OwnChecksNotRunning
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.OwnChecksNotRunning,
        level: InstallationHealthLevel.Fix,
        title: catalogue.title,
        words: late.isAlertsLate
          ? catalogue.words
          : INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
        fix: catalogue.fix,
        times: { time: late.since },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
      }),
    ];
  }

  /*
   * The heartbeat URL that did not take the last heartbeat (#12784): worth
   * a look, since whoever watches from outside then hears nothing while
   * all is well, and is not warned when it is not. Its guide is the
   * install's own.
   */
  public static selfHeartbeatFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const attempt: SelfHeartbeatAttempt | null =
      facts.selfHeartbeat?.lastAttempt || null;

    if (!attempt || SelfHeartbeatHealthUtil.isTaken(attempt)) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.SelfHeartbeatNotTaken
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.SelfHeartbeatNotTaken,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words:
          attempt.statusCode === null
            ? catalogue.words
            : INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
        fix: catalogue.fix,
        values:
          attempt.statusCode === null
            ? {}
            : { status: String(attempt.statusCode) },
        times: { time: attempt.at },
        guidePath:
          facts.queueWorkers?.installKind === ServerInstallKind.Kubernetes
            ? INSTALLATION_HEALTH_GUIDES.selfHeartbeatOnKubernetes
            : INSTALLATION_HEALTH_GUIDES.selfHeartbeat,
      }),
    ];
  }

  /*
   * Each global probe that is behind, the one behind longest first: worth
   * a look, since its monitors are checked, if less often than set (#9488),
   * and the same of its network devices (#9499), each with its own fix. A
   * probe that does not report at all is the server setup checklist's.
   *
   * Each says how far behind it is once that is known ("behind by 11
   * hours", #11543), and since when, in the reader's zone and on their
   * clock. While App replicas refuse the probes their work, its fix is not
   * the probe's settings - on 27 November 2026 it sent master admins to
   * resize global probes OneUptime was handing nothing to - but that
   * nothing on the probe needs to change (#11322). Otherwise one behind on
   * its network devices says what to set to keep up, when OneUptime can
   * tell (getDevicePollFix, #11880). A probe that Docker Compose runs, and
   * that says whose settings in config.env it is set by, is told its own
   * setting (getComposeProbeSetting): probe-2's, never probe-1's.
   */
  public static probeFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const behind: Array<InstallationHealthProbeBehind> = [
      ...(facts.globalProbesBehind || []),
    ].sort(
      (
        a: InstallationHealthProbeBehind,
        b: InstallationHealthProbeBehind,
      ): number => {
        return (Date.parse(a.since) || 0) - (Date.parse(b.since) || 0);
      },
    );
    const isWorkRefused: boolean = ProbeWorkRefusalsUtil.isRefusingNow(
      facts.probeWorkRefusals || null,
    );

    return behind.map(
      (probe: InstallationHealthProbeBehind): InstallationHealthFinding => {
        const work: ProbeBehindWork =
          probe.work || ProbeBehindWork.MonitorChecks;
        const findingId: InstallationHealthFindingId =
          work === ProbeBehindWork.DevicePolls
            ? InstallationHealthFindingId.GlobalProbeDevicesBehind
            : InstallationHealthFindingId.GlobalProbeBehind;
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[findingId];
        const behindBy: ProbeBehindBy | null =
          typeof probe.behindByMs === "number" &&
          Number.isFinite(probe.behindByMs) &&
          probe.behindByMs > 0
            ? ProbeBehindUtil.getBehindByAmount(probe.behindByMs)
            : null;
        const hasTime: boolean = !Number.isNaN(Date.parse(probe.since));
        const composeSetting: string | null = isWorkRefused
          ? null
          : InstallationHealthUtil.getComposeProbeSetting({
              configEnvPrefix: probe.configEnvPrefix,
              work: work,
            });
        const sizedFix: InstallationHealthDevicePollFix | null =
          work === ProbeBehindWork.DevicePolls && !isWorkRefused
            ? InstallationHealthUtil.getDevicePollFix(
                probe.capacity,
                composeSetting,
              )
            : null;
        const ownFix: string | null = composeSetting
          ? work === ProbeBehindWork.DevicePolls
            ? INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls
            : INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks
          : null;
        const plurals: Record<string, InstallationHealthPlural> = {
          ...(behindBy
            ? {
                behindBy: {
                  count: behindBy.count,
                  ...INSTALLATION_HEALTH_BEHIND_BY[behindBy.unit],
                },
              }
            : {}),
          ...(sizedFix ? sizedFix.plurals : {}),
        };

        return InstallationHealthUtil.finding({
          id: `${findingId}-${probe.id}`,
          level: InstallationHealthLevel.Warn,
          title: words.title,
          words: behindBy
            ? INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS[work]
            : words.words,
          fix: isWorkRefused
            ? INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX
            : sizedFix
              ? sizedFix.fix
              : ownFix || words.fix,
          values: {
            probe: probe.name,
            ...(hasTime
              ? {}
              : { time: InstallationHealthUtil.formatTime(probe.since) }),
            ...(sizedFix
              ? sizedFix.values
              : composeSetting
                ? { setting: composeSetting }
                : {}),
          },
          plurals: Object.keys(plurals).length > 0 ? plurals : undefined,
          times: hasTime ? { time: probe.since } : undefined,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          guidePath: INSTALLATION_HEALTH_GUIDES.probeBehind,
        });
      },
    );
  }

  /*
   * A Docker Compose probe's own setting for the work it is behind on -
   * GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY for probe-2 - by whose
   * settings in config.env it says it is set by (#11880). Null when it did
   * not say, or said something that is not a probe's prefix
   * (readProbeConfigEnvPrefix): its fix then names both probes' settings.
   */
  public static getComposeProbeSetting(data: {
    configEnvPrefix: string | undefined;
    work: ProbeBehindWork;
  }): string | null {
    const prefix: string | null = readProbeConfigEnvPrefix(
      data.configEnvPrefix,
    );

    return prefix
      ? `${prefix}${COMPOSE_PROBE_SETTING_SUFFIXES[data.work]}`
      : null;
  }

  /*
   * A global probe behind on its network devices, in its fix (#11880): how
   * many devices it polls a minute against how many it needs to, and what
   * to set, the value as it is typed - on its one copy, `setting` when it
   * is a Docker Compose probe's own (getComposeProbeSetting). Null when
   * OneUptime cannot tell, and when its copies did not say how many they
   * may poll at once (before 18.3.0): its fix then says to raise the
   * setting, as before.
   */
  public static getDevicePollFix(
    capacity: ProbeDevicePollCapacity | undefined,
    setting: string | null = null,
  ): InstallationHealthDevicePollFix | null {
    if (!capacity) {
      return null;
    }

    const plurals: Record<string, InstallationHealthPlural> = {
      polls: {
        count: ProbeDevicePollCapacityUtil.roughly(capacity.pollsPerMinute),
        ...INSTALLATION_HEALTH_ABOUT_DEVICES,
      },
      due: {
        count: ProbeDevicePollCapacityUtil.roughly(capacity.pollsDuePerMinute),
        ...INSTALLATION_HEALTH_ABOUT_DEVICES,
      },
    };

    if (capacity.verdict === ProbeDevicePollCapacityVerdict.CatchingUp) {
      return {
        fix: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.catchingUp,
        values: {},
        plurals: plurals,
      };
    }

    if (
      capacity.verdict !== ProbeDevicePollCapacityVerdict.NeedsMore ||
      capacity.suggestedCopies === null ||
      capacity.suggestedPollsAtOnceEach === null
    ) {
      return null;
    }

    const value: string = capacity.suggestedPollsAtOnceEach.toString();

    if (capacity.suggestedCopies === 1) {
      return setting
        ? {
            fix: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
            values: { setting: setting, value: value },
            plurals: plurals,
          }
        : {
            fix: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
            values: { value: value },
            plurals: plurals,
          };
    }

    return {
      fix: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
      values: {
        copies: capacity.suggestedCopies.toString(),
        value: value,
      },
      plurals: plurals,
    };
  }

  /*
   * The App replicas that answer most of the probes' requests for work
   * busy now (#11323): one finding to fix, naming them, since when the
   * first began, and how many probes they refused - the most any one of
   * them did, since a probe's requests reach more than one. On 27 November
   * 2026 every replica did for twelve hours, and nothing here said so. A
   * replica that has stopped is not one: the master admins hear when the
   * episode is over (ServerAlerts).
   */
  public static probeWorkFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const refusing: Array<ProbeWorkRefusal> =
      ProbeWorkRefusalsUtil.getRefusingNow(facts.probeWorkRefusals || null);

    if (refusing.length === 0) {
      return [];
    }

    const since: Date | null = ProbeWorkRefusalsUtil.getSince(refusing);

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.ProbeWorkRefused,
        level: InstallationHealthLevel.Fix,
        values: {
          replicas: refusing
            .map((replica: ProbeWorkRefusal): string => {
              return replica.replica;
            })
            .join(", "),
        },
        plurals: {
          probes: {
            count: ProbeWorkRefusalsUtil.getProbeCount(refusing),
            ...INSTALLATION_HEALTH_PROBES,
          },
        },
        times: since ? { time: since.toISOString() } : undefined,
        guidePath: INSTALLATION_HEALTH_GUIDES.probeBehind,
      }),
    ];
  }

  public static versionFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (!facts.version.isUpdateAvailable || !facts.version.latest) {
      return [];
    }

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.UpdateAvailable,
        level: InstallationHealthLevel.Warn,
        values: {
          current: facts.version.current,
          latest: facts.version.latest,
        },
        guidePath: INSTALLATION_HEALTH_GUIDES.upgrading,
      }),
    ];
  }

  /*
   * The server setup checklist's open steps, in its words: a required one
   * is something to fix, a recommended one worth a look. An optional one
   * is a choice, not a fault, unless it is set up and failing.
   */
  public static setupFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (!facts.serverSetup) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];

    for (const check of facts.serverSetup.checks) {
      if (check.isFinished) {
        continue;
      }

      // Master admins without two-factor authentication: said with their names (#12782).
      if (
        check.id === ServerSetupCheckId.MasterAdminTwoFactor &&
        check.status === ServerSetupStatus.NotSetUp &&
        check.masterAdminsWithoutTwoFactor &&
        check.masterAdminsWithoutTwoFactor.length > 0
      ) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.MasterAdminWithoutTwoFactor,
            level: InstallationHealthLevel.Warn,
            values: { emails: check.masterAdminsWithoutTwoFactor.join(", ") },
            plurals: {
              admins: {
                count: check.masterAdminsWithoutTwoFactor.length,
                ...INSTALLATION_HEALTH_MASTER_ADMINS,
              },
            },
            adminPath: SERVER_SETUP_ADMIN_PATHS.users,
          }),
        );
        continue;
      }

      let level: InstallationHealthLevel | null = null;

      if (check.tier === ServerSetupCheckTier.Required) {
        level = InstallationHealthLevel.Fix;
      } else if (check.tier === ServerSetupCheckTier.Recommended) {
        level = InstallationHealthLevel.Warn;
      } else if (check.status === ServerSetupStatus.Failing) {
        level = InstallationHealthLevel.Warn;
      }

      const words: string = ServerSetupChecklistUtil.getStatusWords(check);

      if (!level || !words) {
        continue;
      }

      const definition: ServerSetupCheckDefinition =
        ServerSetupChecklistUtil.getDefinition(check.id);

      findings.push(
        InstallationHealthUtil.finding({
          id: `setup-${check.id}`,
          level: level,
          title: definition.title,
          words: words,
          fix: INSTALLATION_HEALTH_SETUP_FIX,
          values: InstallationHealthUtil.setupValues(check),
          adminPath: definition.adminPath || null,
          guidePath: definition.guidePath || null,
        }),
      );
    }

    return findings;
  }

  private static setupValues(
    check: ServerSetupCheckResult,
  ): Record<string, string> {
    return check.time
      ? { time: InstallationHealthUtil.formatTime(check.time) }
      : {};
  }

  // Every finding, worst first: what to fix, then what is worth a look.
  public static evaluate(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [
      ...InstallationHealthUtil.datastoreFindings(facts),
      ...InstallationHealthUtil.valkeyHealthFindings(facts),
      ...InstallationHealthUtil.postgresHealthFindings(facts),
      ...InstallationHealthUtil.clickhouseHealthFindings(facts),
      ...InstallationHealthUtil.migrationFindings(facts),
      ...InstallationHealthUtil.databaseAheadFindings(facts),
      ...InstallationHealthUtil.queueWorkerFindings(facts),
      ...InstallationHealthUtil.ownCheckFindings(facts),
      ...InstallationHealthUtil.selfHeartbeatFindings(facts),
      ...InstallationHealthUtil.diskFindings(facts),
      ...InstallationHealthUtil.tlsCertificateFindings(facts),
      ...InstallationHealthUtil.enterpriseLicenseFindings(facts),
      ...InstallationHealthUtil.runtimeConfigFindings(facts),
      ...InstallationHealthUtil.setupFindings(facts),
      ...InstallationHealthUtil.extendedSendingChannelFindings(facts),
      ...InstallationHealthUtil.queueFindings(facts),
      ...InstallationHealthUtil.probeWorkFindings(facts),
      ...InstallationHealthUtil.probeFindings(facts),
      ...InstallationHealthUtil.probeFleetFindings(facts),
      ...InstallationHealthUtil.versionFindings(facts),
    ];

    return InstallationHealthUtil.worstFirst(findings);
  }

  // Fix before warn, keeping each level's order.
  public static worstFirst(
    findings: Array<InstallationHealthFinding>,
  ): Array<InstallationHealthFinding> {
    return [
      ...findings.filter((finding: InstallationHealthFinding): boolean => {
        return finding.level === InstallationHealthLevel.Fix;
      }),
      ...findings.filter((finding: InstallationHealthFinding): boolean => {
        return finding.level !== InstallationHealthLevel.Fix;
      }),
    ];
  }

  /*
   * What was looked at. A check that could not run is left out rather than
   * read as all right (#12927): whether a server works the queues, where
   * Valkey would not say, and OneUptime's own checks, where their runs could
   * not be read. `npm run doctor` says the queues are moving only when the
   * first is listed.
   */
  public static getChecked(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthCheck> {
    return Object.values(InstallationHealthCheck).filter(
      (check: InstallationHealthCheck): boolean => {
        switch (check) {
          case InstallationHealthCheck.QueueWorkers:
            return QueueWorkersHealthUtil.isChecked(facts.queues);
          case InstallationHealthCheck.OwnChecks:
            return Boolean(facts.ownChecks);
          default:
            return true;
        }
      },
    );
  }

  public static getAnswer(data: {
    facts: InstallationHealthFacts;
    addressProof: string | null;
    checkedAt: string;
  }): InstallationHealthAnswer {
    return {
      findings: InstallationHealthUtil.evaluate(data.facts),
      checked: InstallationHealthUtil.getChecked(data.facts),
      version: data.facts.version,
      products: InstallationHealthUtil.getProducts(data.facts.serverProducts),
      // Only from a server that sends one: an answer without it is as before.
      ...(data.facts.selfHeartbeat
        ? { selfHeartbeat: data.facts.selfHeartbeat }
        : {}),
      addressProof: data.addressProof,
      checkedAt: data.checkedAt,
    };
  }

  // Which products the server switches off, for a terminal (#7481); null without an answer.
  public static getProducts(
    answer: ServerProductsAnswer | null | undefined,
  ): InstallationHealthProducts | null {
    if (!answer) {
      return null;
    }

    const titled: (product: ProductKey) => InstallationHealthProduct = (
      product: ProductKey,
    ): InstallationHealthProduct => {
      return { product: product, title: getProductTitle(product) };
    };

    const switchedOff: Array<ProductKey> = SWITCHABLE_PRODUCTS.filter(
      (product: ProductKey): boolean => {
        return answer.switchedOff.includes(product);
      },
    );

    return {
      switchableCount: SWITCHABLE_PRODUCTS.length,
      onCount: SWITCHABLE_PRODUCTS.length - switchedOff.length,
      preset: answer.preset,
      presetTitle: answer.preset ? PRESET_TITLES[answer.preset] : null,
      source: answer.source,
      switchedOff: switchedOff.map(titled),
      unknownNames: InstallationHealthUtil.readNames(
        answer.startingValueUnknownNames,
      ),
      isTelemetryIngestionStopped: answer.isTelemetryIngestionStopped,
      offByIngestion: PRODUCT_KEYS.filter((product: ProductKey): boolean => {
        return (
          answer.off[product] ===
          ServerProductOffReason.TelemetryIngestionStopped
        );
      }).map(titled),
      shouldSuggestStoppingIngestion: answer.shouldSuggestStoppingIngestion,
    };
  }

  // Names an operator typed, as many and as long as a terminal line takes.
  private static readNames(value: unknown): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    return (value as Array<unknown>)
      .map((name: unknown): string => {
        // No control character reaches a terminal.
        return typeof name === "string"
          ? Array.from(name)
              .filter((character: string): boolean => {
                return character >= " " && character !== "\u007f";
              })
              .join("")
              .trim()
              .slice(0, MAX_UNKNOWN_NAME_LENGTH)
          : "";
      })
      .filter((name: string): boolean => {
        return name.length > 0;
      })
      .slice(0, MAX_UNKNOWN_NAMES);
  }

  // Products as a browser reads them back: known keys, with their names.
  private static readProducts(
    value: unknown,
  ): Array<InstallationHealthProduct> {
    if (!Array.isArray(value)) {
      return [];
    }

    const products: Array<InstallationHealthProduct> = [];

    for (const entry of value as Array<unknown>) {
      const product: unknown = isObject(entry) ? entry["product"] : null;

      if (
        isProductKey(product) &&
        !products.some((known: InstallationHealthProduct): boolean => {
          return known.product === product;
        })
      ) {
        products.push({ product: product, title: getProductTitle(product) });
      }
    }

    return products;
  }

  // What the doctor's answer says of the products, or null when it says nothing (an older server).
  public static parseProducts(
    value: unknown,
  ): InstallationHealthProducts | null {
    if (!isObject(value)) {
      return null;
    }

    const switchedOff: Array<InstallationHealthProduct> =
      InstallationHealthUtil.readProducts(value["switchedOff"]);
    const preset: ServerProductsPreset | null = isServerProductsPreset(
      value["preset"],
    )
      ? value["preset"]
      : null;

    return {
      switchableCount: SWITCHABLE_PRODUCTS.length,
      onCount: SWITCHABLE_PRODUCTS.length - switchedOff.length,
      preset: preset,
      presetTitle: preset ? PRESET_TITLES[preset] : null,
      source:
        value["source"] === ServerProductsSource.Saved
          ? ServerProductsSource.Saved
          : ServerProductsSource.StartingValue,
      switchedOff: switchedOff,
      unknownNames: InstallationHealthUtil.readNames(value["unknownNames"]),
      isTelemetryIngestionStopped:
        value["isTelemetryIngestionStopped"] === true,
      offByIngestion: InstallationHealthUtil.readProducts(
        value["offByIngestion"],
      ),
      shouldSuggestStoppingIngestion:
        value["shouldSuggestStoppingIngestion"] === true,
    };
  }

  /*
   * The answer, read in a browser, or null when it is not one (a failed
   * read, a proxy's page). A finding that is not one is left out.
   */
  public static parseAnswer(value: unknown): InstallationHealthAnswer | null {
    if (!isObject(value) || !Array.isArray(value["findings"])) {
      return null;
    }

    const findings: Array<InstallationHealthFinding> = [];

    for (const row of value["findings"] as Array<unknown>) {
      if (!isObject(row)) {
        continue;
      }

      const id: string | null = readText(row["id"], 100);
      const title: string | null = readText(row["title"], 200);
      const words: string | null = readText(row["words"]);
      const level: InstallationHealthLevel | null = Object.values(
        InstallationHealthLevel,
      ).includes(row["level"] as InstallationHealthLevel)
        ? (row["level"] as InstallationHealthLevel)
        : null;

      if (!id || !title || !words || !level) {
        continue;
      }

      const values: Record<string, string> = {};

      if (isObject(row["values"])) {
        for (const [key, entry] of Object.entries(row["values"])) {
          if (typeof entry === "string" || typeof entry === "number") {
            values[key] = String(entry).slice(0, 2000);
          }
        }
      }

      findings.push(
        InstallationHealthUtil.finding({
          id: id,
          level: level,
          title: title,
          words: words,
          fix: readText(row["fix"]),
          values: values,
          plurals: InstallationHealthUtil.readPlurals(row["plurals"]),
          times: InstallationHealthUtil.readTimes(row["times"]),
          adminPath: InstallationHealthUtil.readPath(row["adminPath"]),
          guidePath: InstallationHealthUtil.readPath(row["guidePath"]),
        }),
      );
    }

    const version: Record<string, unknown> = isObject(value["version"])
      ? value["version"]
      : {};

    return {
      findings: InstallationHealthUtil.worstFirst(findings),
      checked: Array.isArray(value["checked"])
        ? (value["checked"] as Array<unknown>).filter(
            (entry: unknown): entry is InstallationHealthCheck => {
              return Object.values(InstallationHealthCheck).includes(
                entry as InstallationHealthCheck,
              );
            },
          )
        : [],
      version: {
        current: readText(version["current"], 100) || "",
        latest: readText(version["latest"], 100),
        isUpdateAvailable: version["isUpdateAvailable"] === true,
        isUpdateCheckDisabled: version["isUpdateCheckDisabled"] === true,
      },
      products: InstallationHealthUtil.parseProducts(value["products"]),
      ...(SelfHeartbeatHealthUtil.read(value["selfHeartbeat"])
        ? {
            selfHeartbeat: SelfHeartbeatHealthUtil.read(value["selfHeartbeat"]),
          }
        : {}),
      addressProof: readText(value["addressProof"], 200),
      checkedAt: readText(value["checkedAt"], 100) || "",
    };
  }

  // A finding's counts, read strictly: a whole count and both its sentences.
  private static readPlurals(
    value: unknown,
  ): Record<string, InstallationHealthPlural> | undefined {
    if (!isObject(value)) {
      return undefined;
    }

    const plurals: Record<string, InstallationHealthPlural> = {};

    for (const [key, entry] of Object.entries(value)) {
      if (!isObject(entry)) {
        continue;
      }

      const count: unknown = entry["count"];
      const one: string | null = readText(entry["one"], 200);
      const other: string | null = readText(entry["other"], 200);

      if (
        typeof count === "number" &&
        Number.isInteger(count) &&
        count >= 0 &&
        one &&
        other
      ) {
        plurals[key] = { count, one, other };
      }
    }

    return Object.keys(plurals).length > 0 ? plurals : undefined;
  }

  // A finding's times, read strictly: each a time a date can be read from.
  private static readTimes(value: unknown): Record<string, string> | undefined {
    if (!isObject(value)) {
      return undefined;
    }

    const times: Record<string, string> = {};

    for (const [key, entry] of Object.entries(value)) {
      const time: string | null = readText(entry, 100);

      if (time && !Number.isNaN(Date.parse(time))) {
        times[key] = time;
      }
    }

    return Object.keys(times).length > 0 ? times : undefined;
  }

  // A path on this server ("/admin/...", "/docs/..."), never another host's address.
  private static readPath(value: unknown): string | null {
    const path: string | null = readText(value, 300);

    if (!path || !path.startsWith("/") || path.startsWith("//")) {
      return null;
    }

    return path;
  }
}
